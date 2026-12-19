//! The macOS window hosts' listener, and each connection's thread, which follows the window
//! program's end through the kernel.

use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;

use dsx_transport::accept_wait::{Held, Release};
use dsx_transport::local::LocalListener;
use dsx_transport::{Connection, Stop, TransportError};

use super::{link_to, read, refusal_is_worth_logging, Wake, HANDSHAKE};
use crate::compositor::window_hosts::{accept_window_host, answer_attached, HostId};
use crate::compositor::window_manager::ManagerEvent;
use crate::program_names::names;
use crate::wm::covers::Covers;
use crate::wm::present::Presenter;
use crate::wm::program_end::{ProgramWatch, EXIT_WAIT};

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
