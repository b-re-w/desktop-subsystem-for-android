//! The renderer's end of the `graphics-memory` link on a Unix host: the guest kernel's connections
//! to a socket of the user's, and the memory it lends on them, handed to gfxstream
//! (`dsx_hal::lent_graphics`).

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

#[cfg(target_os = "macos")]
use dsa_host_core::host_facts::host::MacFacts as Computer;
#[cfg(not(target_os = "macos"))]
use dsa_host_core::host_facts::host::ProcFacts as Computer;
use dsa_host_core::host_facts::HostFacts;
use dsx_hal::lent_graphics::{host::Files, LentGraphics, Log, SetSharedMemory};

use crate::user_link::UserLink;

/// Serves the kernel's `graphics-memory` connections at `place`, for as long as the process runs,
/// with the renderer whose `dsx_gfx_set_shared_graphics_memory4` is `set`. `cap` is the cap the
/// user's settings put on what the window holds, in bytes (0 for none). `log` hears what became of
/// the memory. The renderer runs already, and is never stopped before the process ends.
///
/// A renderer that starts again listens again, and the kernel hears so: the next guest process
/// that opens its graphics memory connects.
pub fn serve(place: &Path, set: SetSharedMemory, cap: u64, log: Log) -> Result<(), String> {
    let host_bytes = Computer
        .physical_memory_kb()
        .map_or(0, |kb| kb.saturating_mul(1024));
    let graphics = LentGraphics::<Files>::new(set, cap, host_bytes, Arc::clone(&log));
    let serve = move |stream: UnixStream| {
        graphics.connection(stream, |stream| Ok(Box::new(stream.try_clone()?)))
    };
    UserLink::bind(place)?
        .serve("dsa-gfx-memory-link", serve, move |why| {
            log(&format!(
                "graphics memory: the guest kernel's memory was not taken: {why}"
            ))
        })
        .map_err(|e| format!("the guest kernel's graphics memory has no thread: {e}"))
}
