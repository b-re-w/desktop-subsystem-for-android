//! What the renderer does with the graphics memory a guest kernel lends it on the
//! `graphics-memory` link ([`crate::graphics_link`]), on every host: it takes the memory into its
//! reservations of the grants table, the release slots and the window ([`Reservations`]), and hands
//! them to gfxstream's allocator.
//!
//! The kernel connects the first time a guest process opens its graphics memory device, and
//! lends the table's first unit on that connection; the renderer writes the table's header there,
//! hands the reservations to gfxstream, and says the table is ready. Each piece and each unit the
//! allocator grows comes on a connection of its own, as the kernel's pages: the guest maps those
//! same pages, so host-visible memory and gralloc buffers are there once and nothing copies them.
//! A piece the allocator drops is unmapped here and dropped there, so its memory goes back to the
//! host at once.
//!
//! How the kernel's memory is mapped is the host's: on Linux and macOS it is files ([`host`]), on
//! Windows sections, which the Windows renderer maps itself.

use std::ffi::{c_int, c_void};
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use dsx_kernel::links::lent::{Pieces, Stream};

use crate::graphics_link::{self, Backs, GraphicsLink, Unbacked};
use crate::graphics_memory::{data_window, table_units_max, DataWindow};

#[cfg(unix)]
#[path = "lent_graphics.posix.rs"]
pub mod host;

/// What a callback that backs memory for the renderer's allocator answers, as the allocator
/// reads it (1, a cap reached, is the allocator's own to say).
const GROW_DONE: c_int = 0;
const GROW_COMMIT_REFUSED: c_int = 2;
const GROW_FAILED: c_int = 3;

/// Backs a piece of the window: the context, its offset and its length.
pub type GrowPiece = unsafe extern "C" fn(*mut c_void, u64, u64) -> c_int;
/// Drops a piece of the window: the context, its offset, and whether to tell who backed it.
pub type ShrinkPiece = unsafe extern "C" fn(*mut c_void, u64, c_int);
/// Backs a unit of the table: the context and its number.
pub type GrowTable = unsafe extern "C" fn(*mut c_void, u64) -> c_int;
/// Drops a unit of the table: the context, its number, and whether to tell who backed it.
pub type ShrinkTable = unsafe extern "C" fn(*mut c_void, u64, c_int);

/// The renderer's `dsx_gfx_set_shared_graphics_memory4`, as `dsx_gfx_backend.h` describes it.
pub type SetSharedMemory = unsafe extern "C" fn(
    *mut u8,
    u64,
    *mut u8,
    u64,
    u64,
    *mut u8,
    u64,
    u64,
    *const u64,
    *const u64,
    u32,
    Option<GrowPiece>,
    Option<ShrinkPiece>,
    Option<GrowTable>,
    Option<ShrinkTable>,
    *mut c_void,
) -> c_int;

/// Where a line about the graphics memory goes.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// A renderer's reservations of the grants table, the release slots and the whole data window, with
/// the kernel's memory mapped in them: an offset in one of the three is the same offset from its
/// reservation's start. Nothing is reserved beyond address space.
pub trait Reservations: Send + Sync + Sized + 'static {
    /// The reservations for `window`, with `first`, the kernel's memory of the table's first
    /// unit, mapped in them: the grants table's part first, and then the release slots'. The
    /// header is written there with a new id, for a window of `window`'s size whose release slots
    /// are in the table's units ([`crate::graphics_memory::write_grants_header`]). Nothing of the
    /// window is mapped.
    fn lent(window: &DataWindow, first: Pieces) -> io::Result<Self>;

    /// The table's reservation in this process and its length.
    fn table(&self) -> (*mut u8, u64);

    /// The release slots' reservation in this process and its length.
    fn slots(&self) -> (*mut u8, u64);

    /// The window's start in this process and its length.
    fn window(&self) -> (*mut u8, u64);

    /// Maps the piece of `length` bytes at `offset` of the window that the kernel lent in
    /// `parts`: each part's offset and its memory. Nothing of it stays mapped when a part cannot
    /// be.
    fn map_piece(&self, offset: u64, length: u64, parts: Vec<(u64, Pieces)>) -> io::Result<()>;

    /// Unmaps the piece at `offset` and lets go of its memory, which goes back to the host once
    /// the kernel lets go of it too.
    fn unmap_piece(&self, offset: u64);

    /// Maps the table's unit `unit` that the kernel lent: the grants table's part, then the
    /// release slots'. Nothing of it stays mapped when it cannot be.
    fn map_unit(&self, unit: u64, memory: Pieces) -> io::Result<()>;

    /// As [`Reservations::unmap_piece`], for the unit `unit` of the table.
    fn unmap_unit(&self, unit: u64);
}

/// What the renderer holds of a guest kernel's graphics memory.
pub struct LentGraphics<R> {
    set: SetSharedMemory,
    /// The cap the user's settings put on what the window holds, in bytes (0 for none).
    cap: u64,
    /// The computer's memory, in bytes, which the window's size follows.
    host_bytes: u64,
    log: Log,
    link: Arc<GraphicsLink<Pieces>>,
    /// Each table the kernel lent, kept: gfxstream may still hold memory it imported from one
    /// whose kernel connection ended, until the guest process that made it is cleaned up.
    tables: Mutex<Vec<Arc<Lent<R>>>>,
}

/// What the renderer's callbacks get as their context: the reservations of one table the kernel
/// lent, and the link its pieces come on.
struct Lent<R> {
    views: R,
    link: Arc<GraphicsLink<Pieces>>,
    log: Log,
}

impl<R: Reservations> LentGraphics<R> {
    /// The graphics memory of a guest for the renderer whose `set` this is, on a computer with
    /// `host_bytes` of memory. `cap` is the cap the user's settings put on what the window holds
    /// (0 for none).
    pub fn new(set: SetSharedMemory, cap: u64, host_bytes: u64, log: Log) -> Arc<Self> {
        Arc::new(LentGraphics {
            set,
            cap,
            host_bytes,
            log,
            link: GraphicsLink::new(),
            tables: Mutex::new(Vec::new()),
        })
    }

    /// Serves one of the kernel's connections, `stream`, from its first byte: the first, which
    /// lends the table and carries the requests, until it ends; or one that lends a piece or a
    /// unit, which is handed to the request that waits for it. `requests` gives another handle of
    /// the same connection, to write requests on.
    pub fn connection<S: Stream>(
        &self,
        mut stream: S,
        requests: impl FnOnce(&S) -> io::Result<Box<dyn Write + Send>>,
    ) -> Result<(), String> {
        let (memory, backs) =
            graphics_link::take(&mut stream).map_err(|e| format!("its memory: {e}"))?;
        if backs != Backs::Table {
            self.link.came(backs, memory);
            return Ok(());
        }
        // A capped window holds the cap's layout, so the cap and not a lack of room refuses.
        let cap_mb = (self.cap != 0).then_some(self.cap >> 20);
        let window = data_window(cap_mb, self.host_bytes)
            .ok_or_else(|| "the host's memory leaves no window for graphics memory".to_string())?;
        let lent = Arc::new(Lent {
            views: R::lent(&window, memory)
                .map_err(|e| format!("the grants table could not be mapped: {e}"))?,
            link: Arc::clone(&self.link),
            log: Arc::clone(&self.log),
        });
        let (table, table_len) = lent.views.table();
        let (slots, slots_len) = lent.views.slots();
        let (start, window_len) = lent.views.window();
        // SAFETY: the views stay while `tables` holds them (never dropped while the renderer
        // runs), and the callbacks take them as their context.
        let code = unsafe {
            (self.set)(
                table,
                table_len,
                slots,
                slots_len,
                1,
                start,
                window_len,
                self.cap,
                std::ptr::null(),
                std::ptr::null(),
                0,
                Some(grow_piece::<R>),
                Some(shrink_piece::<R>),
                Some(grow_table::<R>),
                Some(shrink_table::<R>),
                Arc::as_ptr(&lent) as *mut c_void,
            )
        };
        self.tables
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(lent);
        if code != 0 {
            // Not said ready: the kernel refuses the device, and the guest copies through the
            // stream.
            return Err(format!("gfxstream refused the grants table ({code})"));
        }
        let requests =
            requests(&stream).map_err(|e| format!("the connection has no second handle: {e}"))?;
        let generation = self
            .link
            .open(requests, window_len, table_units_max(&window))
            .map_err(|e| format!("the kernel was not told the table is ready: {e}"))?;
        (self.log)(&format!(
            "graphics memory: a window of {} MiB shared with the guest kernel, which lends each \
             piece as apps allocate; host-visible memory goes there where the driver takes it, and \
             is copied through the stream elsewhere",
            window_len >> 20
        ));
        self.link.follow(&mut stream, generation);
        (self.log)(
            "graphics memory: the guest kernel ended its graphics memory; what gfxstream holds of \
             it goes as the guest lets go",
        );
        Ok(())
    }
}

/// Asks the kernel to back the piece at `offset` and maps what it lends into the window. Called
/// by gfxstream's allocator on the thread of the allocation that needs it, with no lock of the
/// allocator held; it waits for the kernel's answer.
///
/// # Safety
/// `context` is the `Lent` handed over with this function.
unsafe extern "C" fn grow_piece<R: Reservations>(
    context: *mut c_void,
    offset: u64,
    length: u64,
) -> c_int {
    // SAFETY: as the caller promises; the views outlive every call.
    let lent = unsafe { &*(context as *const Lent<R>) };
    match lent.link.grow_piece(offset, length) {
        Ok(parts) => {
            let parts = (parts.into_iter())
                .map(|(at, _, memory)| (at, memory))
                .collect();
            match lent.views.map_piece(offset, length, parts) {
                Ok(()) => GROW_DONE,
                Err(why) => {
                    lent.link.drop_piece(offset);
                    (lent.log)(&format!(
                        "graphics memory: a piece the guest kernel lent could not be mapped \
                         ({why}); it is copied through the stream"
                    ));
                    GROW_FAILED
                }
            }
        }
        // The kernel could not make the memory: the host would not give it.
        Err(Unbacked::Refused) => GROW_COMMIT_REFUSED,
        Err(Unbacked::Gone) => GROW_FAILED,
    }
}

/// Unmaps the piece at `offset`, and with `tell` has the kernel drop it, so its memory goes back
/// to the host.
///
/// # Safety
/// `context` is the `Lent` handed over with this function.
unsafe extern "C" fn shrink_piece<R: Reservations>(context: *mut c_void, offset: u64, tell: c_int) {
    // SAFETY: as the caller promises.
    let lent = unsafe { &*(context as *const Lent<R>) };
    lent.views.unmap_piece(offset);
    if tell != 0 {
        lent.link.drop_piece(offset);
    }
}

/// Asks the kernel to back the table's unit `unit` and maps what it lends into the table's and
/// the slots' reservations.
///
/// # Safety
/// `context` is the `Lent` handed over with this function.
unsafe extern "C" fn grow_table<R: Reservations>(context: *mut c_void, unit: u64) -> c_int {
    // SAFETY: as the caller promises; the views outlive every call.
    let lent = unsafe { &*(context as *const Lent<R>) };
    match lent.link.grow_unit(unit) {
        Ok(memory) => match lent.views.map_unit(unit, memory) {
            Ok(()) => GROW_DONE,
            Err(why) => {
                lent.link.drop_unit(unit);
                (lent.log)(&format!(
                    "graphics memory: a unit of the grants table the guest kernel lent could not \
                     be mapped: {why}"
                ));
                GROW_FAILED
            }
        },
        Err(Unbacked::Refused) => GROW_COMMIT_REFUSED,
        Err(Unbacked::Gone) => GROW_FAILED,
    }
}

/// Unmaps the table's unit `unit`, and with `tell` has the kernel drop it.
///
/// # Safety
/// `context` is the `Lent` handed over with this function.
unsafe extern "C" fn shrink_table<R: Reservations>(context: *mut c_void, unit: u64, tell: c_int) {
    // SAFETY: as the caller promises.
    let lent = unsafe { &*(context as *const Lent<R>) };
    lent.views.unmap_unit(unit);
    if tell != 0 {
        lent.link.drop_unit(unit);
    }
}
