//! The window manager's end of the app window hosts' connections.
//!
//! The window hosts dial the window manager's socket (`window-manager.sock` in the user's DSA
//! folder, mode 0600). A thread takes each connection, runs the handshake and the `Attach`,
//! and reads what the window host says from then on: what the user did to its windows goes
//! to the manager, each frame it showed to the presenter, and whether its windows are covered
//! to [`Covers`]. A malformed message is logged and dropped; it never ends the window manager.
//!
//! The program's end is followed from its `Attach` on, through the kernel
//! ([`super::program_end`]). When the connection breaks without the window manager ending it,
//! the thread reads that end, waiting a moment for it, so the manager knows whether it crashed.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dsa_host_core::accept_wait::{Held, Release};
use dsa_host_core::compositor::window_hosts::{
    accept_window_host, answer_attached, report_from_wire, HostId,
};
use dsa_host_core::compositor::window_manager::ManagerEvent;
use dsa_host_core::host_api::HostApiClient;
use dsa_host_unix::socket::{UnixLocalConnector, UnixLocalListener};
use dsa_protocol::window_host::types::envelope::Body;
use dsa_protocol::window_host::HandshakeError;
use dsa_protocol::window_host::{decode, encode_body};
use dsa_transport::local::LocalListener;
use dsa_transport::{Closer, Connection, FrameSender, Stop, StopRegistration, TransportError};

use super::covers::Covers;
use super::present::Presenter;
use super::program_end::{ProgramWatch, EXIT_WAIT};
use dsx_window::program_names::names;

/// The build the window manager names itself by to the window hosts.
pub const BUILD: &str = concat!("dsa-wm ", env!("CARGO_PKG_VERSION"));

/// How long one call to the service may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// A client of the service's local API at `host_api`, named by [`BUILD`].
pub fn connect(host_api: &Path) -> Result<HostApiClient, String> {
    let mut connector = UnixLocalConnector {
        path: host_api.to_path_buf(),
    };
    HostApiClient::connect(&mut connector, BUILD, CALL_TIMEOUT).map_err(|e| e.to_string())
}

/// What wakes the window manager's loop, with the subsystem's app (`A`) and pin request
/// (`P`) types.
pub enum Wake<A, P> {
    /// An event for the manager.
    Manager(ManagerEvent<Arc<HostLink>, A, P>),
    /// A frame came to wait for its window host's answer with a deadline earlier than the loop
    /// knew of ([`Presenter::next_due`]).
    Frames,
}

/// The window manager's socket at `socket` (mode 0600), its folder made first. An error when
/// it cannot be made.
pub fn bind(socket: &Path) -> Result<UnixLocalListener, String> {
    if let Some(folder) = socket.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("creating {}: {e}", folder.display()))?;
    }
    UnixLocalListener::bind(socket, 0o600)
        .map_err(|e| format!("listening on {}: {e}", socket.display()))
}

/// How long a window host may take over its handshake.
const HANDSHAKE: Duration = Duration::from_secs(5);

/// The window manager's end of one window host's connection.
pub struct HostLink {
    id: HostId,
    /// The window host's process, which the frame surfaces are sent to.
    process_id: u32,
    sender: Mutex<Option<Box<dyn FrameSender>>>,
    closed: AtomicBool,
    /// Ends the read of the window host's connection, so closing the link wakes it at once.
    closer: Option<Closer>,
}

impl HostLink {
    pub fn id(&self) -> HostId {
        self.id
    }

    pub fn process_id(&self) -> u32 {
        self.process_id
    }

    /// A link that sends nowhere but succeeds, for tests of what depends on one.
    #[cfg(test)]
    pub fn silent(id: HostId, process_id: u32) -> HostLink {
        HostLink::recording(id, process_id).0
    }

    /// A link that keeps what it is sent, for tests of what depends on one.
    #[cfg(test)]
    pub fn recording(id: HostId, process_id: u32) -> (HostLink, Arc<Mutex<Vec<Vec<u8>>>>) {
        struct Recording(Arc<Mutex<Vec<Vec<u8>>>>);
        impl FrameSender for Recording {
            fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
                self.0.lock().unwrap().push(frame.to_vec());
                Ok(())
            }
        }
        let sent = Arc::default();
        let link = HostLink {
            id,
            process_id,
            sender: Mutex::new(Some(Box::new(Recording(Arc::clone(&sent))))),
            closed: AtomicBool::new(false),
            closer: None,
        };
        (link, sent)
    }

    /// Sends `body` to the window host. False when the connection is gone.
    pub fn send(&self, body: Body) -> bool {
        let frame = encode_body(body);
        let mut sender = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        match sender.as_mut() {
            Some(sender) => sender.send(&frame).is_ok(),
            None => false,
        }
    }

    /// Ends the connection; the window host then exits.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.sender.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(closer) = &self.closer {
            closer.close();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

/// Takes window hosts from `listener` until `stop` is set: only those of `own`, the user the
/// window manager runs as, which the manager names itself to as `build`. An error when no
/// thread can serve them.
#[allow(clippy::too_many_arguments)]
pub fn listen<A: Send + 'static, P: Send + 'static>(
    mut listener: Box<dyn LocalListener>,
    own: String,
    build: &'static str,
    events: Sender<Wake<A, P>>,
    presenter: Arc<Presenter>,
    covers: Arc<Covers>,
    stop: Stop,
) -> Result<(), String> {
    thread::Builder::new()
        .name(names().thread("hosts"))
        .spawn(move || {
            let mut next = 1u64;
            // The accept sleeps until a window host connects; the stop ends it at once.
            let _closing = stop.close_on_stop(listener.closer());
            // A listener that fails for itself (no descriptor left for a new connection) fails
            // again at once until a window host's connection ends and gives one back, so the
            // loop sleeps until one does; with none connected, nothing will.
            let held = Held::new();
            let _waking = stop.close_on_stop(held.closer());
            while !stop.is_stopped() {
                let since = held.mark();
                let (connection, peer) = match listener.accept(None) {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        if stop.is_stopped() {
                            break;
                        }
                        names().log(&format!(
                            "could not take an app window's connection: {error}"
                        ));
                        if error == TransportError::Closed {
                            break;
                        }
                        match held.wait_for_release(since) {
                            Release::Released => continue,
                            Release::Ended => break,
                            Release::NothingHeld => {
                                names().log(
                                    "no app window is connected whose end could give back what \
                                     the listener lacks, so no more app windows are taken",
                                );
                                break;
                            }
                        }
                    }
                };
                // The socket is the user's alone; anyone else is refused all the same.
                if peer.user != own {
                    names().log(&format!(
                        "refused a window host of another user ({})",
                        peer.user
                    ));
                    continue;
                }
                let id = HostId(next);
                next += 1;
                let (events, presenter, covers, stop) = (
                    events.clone(),
                    Arc::clone(&presenter),
                    Arc::clone(&covers),
                    stop.clone(),
                );
                let hold = held.hold();
                let _ = thread::Builder::new()
                    .name(names().thread("host"))
                    .spawn(move || {
                        // Dropped after the connection, which `serve` ends first.
                        let _hold = hold;
                        serve(connection, id, build, events, presenter, covers, stop)
                    });
            }
        })
        .map_err(|e| format!("the window hosts cannot be served: {e}"))?;
    Ok(())
}

/// Whether a failed handshake says something. The service checks that the window manager is
/// up by connecting to its socket and dropping the connection without a word, about every
/// five seconds, so a peer that closes before its hello is that check and not a window host
/// that failed: logging it filled the log with a refusal per check.
fn refusal_is_worth_logging(why: &str) -> bool {
    why != HandshakeError::Transport(TransportError::Closed).to_string()
}

fn serve<A, P>(
    mut connection: Box<dyn Connection>,
    id: HostId,
    build: &str,
    events: Sender<Wake<A, P>>,
    presenter: Arc<Presenter>,
    covers: Arc<Covers>,
    stop: Stop,
) {
    let attach = match accept_window_host(&mut *connection, build, HANDSHAKE) {
        Ok(attach) => attach,
        Err(why) => {
            if refusal_is_worth_logging(&why) {
                names().log(&format!("refused an app window's connection: {why}"));
            }
            return;
        }
    };
    // There is no GPU to name: a Mac's window hosts show the frames on the system's GPU.
    if let Err(why) = answer_attached(&mut *connection, None) {
        names().log(&why);
        return;
    }
    let Some(sender) = connection.try_clone_sender() else {
        names().log("an app window's connection cannot be shared");
        return;
    };
    let (link, _closing) = match link_to(&*connection, id, attach.process_id, sender, &stop) {
        Ok(linked) => linked,
        Err(why) => {
            names().log(&why);
            return;
        }
    };
    let package = attach.package_name.clone();
    let process_id = attach.process_id;
    // Followed from now, so the end read when the connection breaks is this program's.
    let watch = ProgramWatch::follow(process_id);
    let attached = ManagerEvent::Attached {
        host: id,
        link: Arc::clone(&link),
        package: attach.package_name,
        launch: attach.launch,
        shortcut: attach.shortcut_id,
    };
    let mut exit = None;
    if events.send(Wake::Manager(attached)).is_ok() {
        let broke = read(
            &mut *connection,
            &link,
            &events,
            &|window, sequence, at| presenter.presented(id, window, sequence, at),
            &covers,
            stop.flag(),
        );
        if let Some(error) = broke {
            // Its windows close with it and the guest ends their tasks, or, when it crashed, it
            // starts again with its windows; the log says which it was.
            let end = watch.end(EXIT_WAIT);
            exit = end.status();
            names().log(&format!(
                "{package}'s window program (process {process_id}) is gone: {error} ({})",
                end.describe()
            ));
        }
    }
    link.close();
    connection.close();
    presenter.host_gone(process_id);
    covers.host_gone(id);
    let _ = events.send(Wake::Manager(ManagerEvent::Gone { host: id, exit }));
}

/// The link to window host `id` (process `process_id`) over `connection`, which `sender` writes
/// to. Closing the link or the window manager's `stop` ends the connection's read at once,
/// through the connection's closer, so the read waits with no timeout and nothing wakes while
/// the window host says nothing. The stop holds the closer as long as the registration lives.
fn link_to(
    connection: &dyn Connection,
    id: HostId,
    process_id: u32,
    sender: Box<dyn FrameSender>,
    stop: &Stop,
) -> Result<(Arc<HostLink>, StopRegistration), String> {
    let closer = connection
        .closer()
        .map_err(|error| format!("an app window's connection cannot be ended: {error}"))?;
    let closing = stop.close_on_stop(closer.clone());
    let link = Arc::new(HostLink {
        id,
        process_id,
        sender: Mutex::new(Some(sender)),
        closed: AtomicBool::new(false),
        closer: Some(closer),
    });
    Ok((link, closing))
}

/// The window host's next message, waited for as long as it takes: only a message, the window
/// host going, [`HostLink::close`] or the window manager's stop ends the wait.
fn next_frame(connection: &mut dyn Connection) -> Result<Vec<u8>, TransportError> {
    connection.recv(None)
}

/// Reads the window host's messages until it goes or the window manager stops. Returns why
/// the connection broke when it broke without the window manager ending it.
/// Each frame a window's host showed goes to `presented`, with the window, the frame's sequence
/// and when it was told.
fn read<A, P>(
    connection: &mut dyn Connection,
    link: &HostLink,
    events: &Sender<Wake<A, P>>,
    presented: &dyn Fn(i32, u64, Instant),
    covers: &Covers,
    stop: &AtomicBool,
) -> Option<TransportError> {
    let id = link.id();
    let mut malformed_logged = false;
    while !stop.load(Ordering::Relaxed) && !link.is_closed() {
        let frame = match next_frame(connection) {
            Ok(frame) => frame,
            Err(_) if link.is_closed() || stop.load(Ordering::Relaxed) => return None,
            Err(error) => return Some(error),
        };
        let Ok(envelope) = decode(&frame) else {
            if !malformed_logged {
                names().log("dropped a malformed message from an app window");
                malformed_logged = true;
            }
            continue;
        };
        let Some(body) = envelope.body else {
            continue;
        };
        if let Body::FramePresented(shown) = &body {
            presented(shown.task_id, shown.sequence, Instant::now());
        } else if let Body::WindowCovered(covered) = &body {
            covers.reported(id, covered.task_id, covered.covered);
        } else if let Some(report) = report_from_wire(&body) {
            if events
                .send(Wake::Manager(ManagerEvent::Report { host: id, report }))
                .is_err()
            {
                return None;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_protocol::window_host::HandshakeError;

    #[test]
    fn a_liveness_probe_that_closes_without_a_hello_is_not_logged_as_a_refusal() {
        // The service checks the window manager is up by connecting to its socket and
        // dropping the connection, about every five seconds.
        assert!(!refusal_is_worth_logging(
            &HandshakeError::Transport(TransportError::Closed).to_string()
        ));
    }

    /// Waits on `connection` as [`read`] does, on a thread of its own, and says through the
    /// returned channel how the wait ended.
    fn waiting(
        mut connection: dsa_transport::memory::MemoryConnection,
    ) -> std::sync::mpsc::Receiver<Result<Vec<u8>, TransportError>> {
        let (ended, end) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let _ = ended.send(next_frame(&mut connection));
        });
        end
    }

    #[test]
    fn fr26_closing_a_window_hosts_link_ends_its_read_at_once_with_no_timer() {
        let (ours, _host) = dsa_transport::memory::connection_pair();
        let wakeups = ours.wakeups();
        let sender = ours.try_clone_sender().unwrap();
        let stop = Stop::new();
        let (link, _closing) = link_to(&ours, HostId(1), 7, sender, &stop).unwrap();
        let end = waiting(ours);
        // A window host that says nothing never wakes the read.
        assert!(end.recv_timeout(Duration::from_millis(500)).is_err());
        assert_eq!(wakeups.count(), 0);
        link.close();
        let ended = end.recv_timeout(Duration::from_secs(5));
        assert_eq!(ended, Ok(Err(TransportError::Closed)));
    }

    #[test]
    fn nfr3_the_window_managers_stop_ends_a_silent_window_hosts_read_at_once() {
        let (ours, _host) = dsa_transport::memory::connection_pair();
        let wakeups = ours.wakeups();
        let sender = ours.try_clone_sender().unwrap();
        let stop = Stop::new();
        let (link, _closing) = link_to(&ours, HostId(2), 7, sender, &stop).unwrap();
        let end = waiting(ours);
        assert!(end.recv_timeout(Duration::from_millis(500)).is_err());
        assert_eq!(wakeups.count(), 0);
        stop.stop();
        let ended = end.recv_timeout(Duration::from_secs(5));
        assert_eq!(ended, Ok(Err(TransportError::Closed)));
        assert!(!link.is_closed());
    }

    #[test]
    fn a_window_host_that_sends_a_broken_hello_is_still_logged() {
        assert!(refusal_is_worth_logging(
            &HandshakeError::Malformed("not a hello".into()).to_string()
        ));
        assert!(refusal_is_worth_logging(
            &HandshakeError::Transport(TransportError::Timeout).to_string()
        ));
    }
}
