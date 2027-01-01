//! The window manager's end of the window hosts' connections, on a host where each app's
//! windows are another program's.
//!
//! The window hosts dial the window manager's socket. A thread takes each connection, runs the
//! handshake and the `Attach`, and reads what the window host says from then on: what the user
//! did to its windows goes to the manager, each frame it showed to the presenter, and whether
//! its windows are covered to [`Covers`]. A malformed message is logged and dropped; it never
//! ends the window manager.
//!
//! The program's end is followed from its `Attach` on, through the kernel
//! ([`super::program_end`]). When the connection breaks without the window manager ending it,
//! the thread reads that end, waiting a moment for it, so the manager knows whether it crashed.
//! The listener and each connection's thread are the `.macos.rs` adapter, which follows the
//! program's end.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dsx_protocol::window_host::types::envelope::Body;
use dsx_protocol::window_host::{decode, encode_body, HandshakeError};
use dsx_transport::{Closer, Connection, FrameSender, Stop, StopRegistration, TransportError};

use super::covers::Covers;
use crate::compositor::window_hosts::{report_from_wire, HostId};
use crate::compositor::window_manager::ManagerEvent;
use crate::program_names::names;

#[cfg(target_os = "macos")]
#[path = "hosts.macos.rs"]
mod listen;
#[cfg(target_os = "macos")]
pub use listen::listen;

/// What wakes the window manager's loop, with the subsystem's app (`A`) and pin request
/// (`P`) types.
pub enum Wake<A, P> {
    /// An event for the manager.
    Manager(ManagerEvent<Arc<HostLink>, A, P>),
    /// A frame came to wait for its window host's answer with a deadline earlier than the loop
    /// knew of (the presenter's `next_due`).
    Frames,
}

/// How long a window host may take over its handshake.
pub const HANDSHAKE: Duration = Duration::from_secs(5);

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

/// Whether a failed handshake says something. The service checks that the window manager is
/// up by connecting to its socket and dropping the connection without a word, about every
/// five seconds, so a peer that closes before its hello is that check and not a window host
/// that failed: logging it filled the log with a refusal per check.
pub fn refusal_is_worth_logging(why: &str) -> bool {
    why != HandshakeError::Transport(TransportError::Closed).to_string()
}

/// The link to window host `id` (process `process_id`) over `connection`, which `sender` writes
/// to. Closing the link or the window manager's `stop` ends the connection's read at once,
/// through the connection's closer, so the read waits with no timeout and nothing wakes while
/// the window host says nothing. The stop holds the closer as long as the registration lives.
pub fn link_to(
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
pub fn read<A, P>(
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
            presented(shown.window_id, shown.sequence, Instant::now());
        } else if let Body::WindowCovered(covered) = &body {
            covers.reported(id, covered.window_id, covered.covered);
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
    use std::thread;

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
        mut connection: dsx_transport::memory::MemoryConnection,
    ) -> std::sync::mpsc::Receiver<Result<Vec<u8>, TransportError>> {
        let (ended, end) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let _ = ended.send(next_frame(&mut connection));
        });
        end
    }

    #[test]
    fn fr26_closing_a_window_hosts_link_ends_its_read_at_once_with_no_timer() {
        let (ours, _host) = dsx_transport::memory::connection_pair();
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
        let (ours, _host) = dsx_transport::memory::connection_pair();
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
