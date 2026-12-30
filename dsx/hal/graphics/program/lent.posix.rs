//! The graphics memory the guest's kernel lends the renderer, on a Unix host: files, which are mapped
//! into the renderer's reservations. What it does with that memory is the same on every host
//! ([`dsx_hal::lent_graphics`]).

use std::os::unix::net::UnixStream;
use std::sync::Arc;

use dsx_hal::lent_graphics::{host::Files, LentGraphics, Log, SetSharedMemory};
#[cfg(target_os = "macos")]
use dsx_memory::host_facts::host::MacFacts as Computer;
#[cfg(not(target_os = "macos"))]
use dsx_memory::host_facts::host::ProcFacts as Computer;
use dsx_memory::host_facts::HostFacts;

/// What the renderer holds of a guest kernel's graphics memory.
pub type KernelGraphics = LentGraphics<Files>;

/// The graphics memory of the guest for the renderer whose `dsx_gfx_set_shared_graphics_memory4` is
/// `set`. `cap` is the cap the user's settings put on what it holds, in bytes (0 for none). It takes
/// nothing before the guest's kernel lends something ([`connection`]).
pub fn memory(set: SetSharedMemory, cap: u64, log: Log) -> Arc<KernelGraphics> {
    let host_bytes = Computer
        .physical_memory_kb()
        .map_or(0, |kb| kb.saturating_mul(1024));
    LentGraphics::new(set, cap, host_bytes, log)
}

/// Serves `stream`, a connection of the guest's kernel to [`dsx_hal::graphics_link::LINK_NAME`],
/// from its first byte until it ends.
pub fn connection(memory: &KernelGraphics, stream: UnixStream) -> Result<(), String> {
    memory.connection(stream, |stream| Ok(Box::new(stream.try_clone()?)))
}
