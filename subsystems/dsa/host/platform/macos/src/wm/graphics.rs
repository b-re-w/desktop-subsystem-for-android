//! The guest's graphics streams.
//!
//! Android's kernel connects each of them to a Unix socket of the window manager's,
//! `<user folder>/vsock/<port>.sock`. The window manager serves each one on a
//! thread of its own through the renderer: the command stream on port 5566, the process pipe
//! on 5567. A stream that breaks ends its own thread and nothing else; Android started again
//! simply connects again.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;

use dsa_host_core::compositor::GraphicsStreamKind;
use dsa_host_unix::user_link::UserLink;

use super::log;
use crate::compositor::renderer::Renderer;

/// Listens on `socket` for the guest's streams of `kind`, and serves each through
/// `renderer`, until `stop` is set. Without a renderer the streams are refused, and the
/// windows open without frames. The accept waits as long as it takes for the guest to connect,
/// so nothing wakes between streams; `stop` is seen when the next stream comes, and the
/// renderer process that serves them ends with its window manager.
pub fn serve(
    socket: PathBuf,
    kind: GraphicsStreamKind,
    renderer: Option<Arc<Renderer>>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let mut link = UserLink::bind(&socket)?;
    thread::Builder::new()
        .name(format!("dsa-wm-graphics-{}", kind.port()))
        .spawn(move || {
            let mut refused_logged = false;
            let taken = link.take(
                &stop,
                || {},
                |stream| {
                    let Some(renderer) = renderer.clone() else {
                        if !refused_logged {
                            log("graphics: no renderer is loaded; Android's frames are refused");
                            refused_logged = true;
                        }
                        return;
                    };
                    let _ = thread::Builder::new()
                        .name(format!("dsa-wm-stream-{}", kind.port()))
                        .spawn(move || {
                            if let Err(why) = renderer.serve(kind.into(), stream) {
                                log(&format!("graphics: {why}"));
                            }
                        });
                },
            );
            if let Err(error) = taken {
                log(&format!(
                    "graphics streams are no longer taken on {}: {error}",
                    socket.display()
                ));
            }
        })
        .map_err(|e| format!("the graphics streams cannot be served: {e}"))?;
    Ok(())
}
