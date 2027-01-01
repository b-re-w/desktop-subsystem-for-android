//! Where the renderer takes the graphics memory that Android's kernel lends, on Windows: the kernel
//! process's `graphics-memory` link, which the renderer serves itself while it runs, so that the kernel
//! hears at once when there is none. What it does with the memory is the shared core's
//! ([`dsx_renderer::lent`]).

use std::sync::Arc;

use dsa_host_core::device_names as device;
use dsa_transport::accept_wait::accept_until_stopped;
use dsa_transport::{Stop, TransportError};
use dsx_renderer::lent::{connection, KernelGraphics};

use crate::compositor::log::renderer_log;
use crate::guest_address::{listening_again, pass_on, GuestAddress};

fn say(line: &str) {
    renderer_log(b'W', &format!("graphics memory: {line}"));
}

/// Serves the link of `guest`'s kernel process for `graphics`. Its connections are taken on a thread of
/// their own, each served on another, for as long as the renderer runs.
pub(super) fn serve(guest: GuestAddress, graphics: Arc<KernelGraphics>) -> Result<(), String> {
    let GuestAddress::Kernel(kernel, session) = guest;
    let mut listener = pass_on(kernel, session, device::GRAPHICS_MEMORY, move |handle| {
        let graphics = Arc::clone(&graphics);
        let pipe = super::owned(handle);
        let started = std::thread::Builder::new()
            .name("dsa-gfx-memory-link".into())
            .spawn(move || {
                if let Err(why) = connection(&graphics, pipe) {
                    say(&format!("the guest kernel's memory was not taken: {why}"));
                }
            });
        if let Err(why) = started {
            say(&format!(
                "a connection of the guest kernel's has no thread: {why}"
            ));
        }
    })
    .map_err(|e| format!("the guest kernel's graphics memory cannot be listened for: {e}"))?;
    std::thread::Builder::new()
        .name("dsa-gfx-memory-links".into())
        .spawn(move || {
            let failed = |error: &TransportError| {
                say(&format!(
                    "the guest kernel's connections cannot be taken: {error}"
                ))
            };
            // Nothing stops it before the process ends.
            let _ = accept_until_stopped(&mut *listener, &Stop::new(), failed, |_, _| {});
        })
        .map_err(|e| format!("the guest kernel's graphics memory has no thread: {e}"))?;
    // A renderer before this one went: the kernel hears that the link is there again, so the
    // next guest process that opens the device connects.
    if let Err(why) = listening_again(kernel, session, device::GRAPHICS_MEMORY) {
        say(&format!(
            "the guest kernel is not told that its graphics memory is served: {why}"
        ));
    }
    Ok(())
}
