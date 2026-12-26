//! The graphics memory of a guest whose kernel is a program of this host, on Windows: the renderer
//! serves the kernel's `graphics-memory` link and maps the memory the kernel lends on it as
//! sections (`RendererGraphicsMemory`). What it does with that memory is the same on every host
//! (`dsx_hal::lent_graphics`).

use std::io;
use std::sync::Arc;

use dsa_host_core::device_names as device;
use dsa_host_core::graphics_memory::DataWindow;
use dsa_transport::accept_wait::accept_until_stopped;
use dsa_transport::stream::StreamSocket;
use dsa_transport::{Stop, TransportError};
use dsx_gfx_sys::EntryPoints;
use dsx_hal::lent_graphics::{LentGraphics, Reservations};
use dsx_kernel::links::lent::Pieces;
use dsx_kernel::links::SHARED_PIECE;
use dsx_memory::gather::CommittedOnTouch;
use dsx_memory::host_facts::{host::ComputerFacts, HostFacts};

use super::lent_graphics::RendererGraphicsMemory;
use super::log::renderer_log;
use crate::guest_address::{listening_again, pass_on};
use crate::guid::Guid;
use crate::pipe::PipeStream;

/// What the renderer holds of a guest kernel's graphics memory.
pub(super) type KernelGraphics = LentGraphics<Sections>;

/// The reservations of one table the kernel lent, with its sections mapped in them.
pub(super) struct Sections {
    views: RendererGraphicsMemory,
    /// The table's and the slots' reservations, where the kernel's pieces are committed as the
    /// renderer first touches them: an entry's page when it writes the entry.
    _touched: [CommittedOnTouch; 2],
}

impl Reservations for Sections {
    fn lent(window: &DataWindow, first: Pieces) -> io::Result<Self> {
        let views = RendererGraphicsMemory::lent(window, first.into_sections(), SHARED_PIECE)?;
        let watch = |(base, len): (*mut u8, u64)| {
            // SAFETY: the reservation holds the kernel's lent pieces where units are mapped and
            // placeholders elsewhere, and stays as long as `Sections`, which holds this.
            unsafe { CommittedOnTouch::new(base, len as usize, true) }
        };
        Ok(Sections {
            _touched: [watch(views.table())?, watch(views.slots())?],
            views,
        })
    }

    fn table(&self) -> (*mut u8, u64) {
        self.views.table()
    }

    fn slots(&self) -> (*mut u8, u64) {
        self.views.slots()
    }

    fn window(&self) -> (*mut u8, u64) {
        self.views.window()
    }

    fn map_piece(&self, offset: u64, length: u64, parts: Vec<(u64, Pieces)>) -> io::Result<()> {
        let parts = (parts.into_iter())
            .map(|(at, pieces)| (at, pieces.into_sections()))
            .collect();
        (self.views).map_lent_piece(offset, length, parts, SHARED_PIECE)
    }

    fn unmap_piece(&self, offset: u64) {
        self.views.unmap_piece(offset);
    }

    fn map_unit(&self, unit: u64, memory: Pieces) -> io::Result<()> {
        (self.views).map_lent_unit(unit, memory.into_sections(), SHARED_PIECE)
    }

    fn unmap_unit(&self, unit: u64) {
        self.views.unmap_table_unit(unit);
    }
}

/// Serves the `graphics-memory` link of the kernel process `kernel`, in the host's session
/// `session`, for gfxstream behind `entry`; `cap` is the cap the user's settings put on what the
/// window holds (0 for none). Its connections are taken on a thread of their own, each served on
/// another, for as long as the renderer runs.
pub(super) fn serve(
    entry: &'static EntryPoints,
    kernel: Guid,
    session: u32,
    cap: u64,
) -> Result<Arc<KernelGraphics>, String> {
    let host_bytes = ComputerFacts
        .physical_memory_kb()
        .map_or(0, |kb| kb.saturating_mul(1024));
    let graphics = LentGraphics::new(
        entry.set_shared_graphics_memory,
        cap,
        host_bytes,
        Arc::new(|line: &str| renderer_log(b'W', line)),
    );
    let serving = Arc::clone(&graphics);
    let mut listener = pass_on(kernel, session, device::GRAPHICS_MEMORY, move |handle| {
        let graphics = Arc::clone(&serving);
        let started = std::thread::Builder::new()
            .name("dsa-gfx-memory-link".into())
            .spawn(move || {
                let served = PipeStream::new(handle)
                    .map_err(|e| format!("the connection could not be read: {e}"))
                    .and_then(|pipe| {
                        graphics.connection(pipe, |pipe| Ok(Box::new(pipe.try_clone()?)))
                    });
                if let Err(why) = served {
                    renderer_log(
                        b'W',
                        &format!("graphics memory: the guest kernel's memory was not taken: {why}"),
                    );
                }
            });
        if let Err(why) = started {
            renderer_log(
                b'W',
                &format!(
                    "graphics memory: a connection of the guest kernel's has no thread: {why}"
                ),
            );
        }
    })
    .map_err(|e| format!("the guest kernel's graphics memory cannot be listened for: {e}"))?;
    std::thread::Builder::new()
        .name("dsa-gfx-memory-links".into())
        .spawn(move || {
            let failed = |error: &TransportError| {
                renderer_log(
                    b'W',
                    &format!(
                        "graphics memory: the guest kernel's connections cannot be taken: {error}"
                    ),
                )
            };
            // Nothing stops it before the process ends.
            let _ = accept_until_stopped(&mut *listener, &Stop::new(), failed, |_, _| {});
        })
        .map_err(|e| format!("the guest kernel's graphics memory has no thread: {e}"))?;
    // A renderer before this one went: the kernel hears that the link is there again, so the
    // next guest process that opens the device connects.
    if let Err(why) = listening_again(kernel, session, device::GRAPHICS_MEMORY) {
        renderer_log(
            b'W',
            &format!(
                "graphics memory: the guest kernel is not told that its graphics memory is \
                 served: {why}"
            ),
        );
    }
    Ok(graphics)
}
