//! The window manager's side of the shared clipboard on macOS.
//!
//! The service runs as root and cannot reach the user's pasteboard, so the window manager,
//! which runs as the user, carries it to the loop every host runs
//! ([`dsa_host_core::clipboard::sync`]), which passes it to the service and puts what the
//! user's Android copies on the pasteboard. The service decides whether anything crosses, from
//! the user's clipboard setting.
//!
//! macOS posts no notice when the pasteboard changes (`NSPasteboard` has only its
//! `changeCount`). What a copy on the Mac is followed by, before it can be pasted in Android,
//! is the user bringing an Android window forward, and every app's activation is announced:
//! `NSWorkspaceDidActivateApplicationNotification` on the shared workspace's notification
//! center. So the change count is read when an app becomes active, the window manager's main
//! thread (which runs AppKit) hears it, and a clip copied on the Mac reaches Android by the
//! time one of its windows is in front. Nothing reads the pasteboard on a timer. Each Android
//! starts with what the pasteboard held when the clipboard's connection was made.

use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;

use dsa_host_unix::socket::UnixLocalConnector;
use dsa_host_unix::socket_starts::SocketStarts;

use super::log;
use super::workspace::{observe, News};
use crate::shell::clipboard::Pasteboard;

/// The build the window manager names itself by on the local API for the clipboard.
const BUILD: &str = concat!("dsa-wm clipboard ", env!("CARGO_PKG_VERSION"));

/// Carries the clipboard between the user's pasteboard and their Android until `stop`, from
/// threads of its own. A pasteboard that cannot be reached is logged; the rest of the window
/// manager goes on.
pub fn share(host_api: PathBuf, stop_signal: dsa_transport::Stop) {
    let (watched, mut board) = match (Pasteboard::general(), Pasteboard::general()) {
        (Ok(watched), Ok(board)) => (watched, board),
        (Err(why), _) | (_, Err(why)) => {
            log(&format!("the clipboard is not shared with Android: {why}"));
            return;
        }
    };
    let (changes, receiver) = dsa_host_core::queue::channel();
    let watched = Mutex::new(watched);
    let activations = observe(News::Activated, move |_| {
        let clip = watched
            .lock()
            .ok()
            .and_then(|mut watched| watched.changed());
        if let Some(clip) = clip {
            let _ = changes.send(clip);
        }
    })
    .map_err(|why| {
        log(&format!(
            "copies on the Mac reach Android only when its clipboard connects: {why}"
        ))
    })
    .ok();
    let started = thread::Builder::new()
        .name("dsa-wm-clipboard".into())
        .spawn(move || {
            let _activations = activations;
            dsa_host_core::clipboard::sync(
                Box::new(UnixLocalConnector {
                    path: host_api.clone(),
                }),
                BUILD,
                &mut board,
                receiver,
                &stop_signal,
                &mut SocketStarts::new(host_api),
                &|line| log(line),
            );
        });
    if let Err(why) = started {
        log(&format!("could not start the clipboard's thread: {why}"));
    }
}
