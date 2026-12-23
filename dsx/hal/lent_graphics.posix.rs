//! The renderer's reservations of a guest kernel's graphics memory where the kernel lends each
//! connection's memory as one file that exists only in memory (Linux, macOS): plain address space,
//! over which the files are mapped shared at their offsets.
//!
//! Nothing keeps a file but its mappings, so unmapping a piece lets go of its memory: it goes back
//! to the host once the kernel lets go of it too.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::sync::{Mutex, MutexGuard};

use dsx_kernel::links::lent::Pieces;
use dsx_kernel::links::SHARED_PIECE;

use super::Reservations;
use crate::graphics_memory::{
    table_units_max, write_grants_header, DataWindow, TABLE_UNIT_BYTES, UNIT_SLOT_BYTES,
    UNIT_TABLE_BYTES,
};
use crate::video_slots::new_region_id;

/// A range of this process's addresses that reaches nothing and takes no memory but where a file
/// is mapped over it.
struct Range {
    base: *mut u8,
    len: u64,
}

// SAFETY: plain addresses; the mutex of who holds it orders every change to what is mapped there.
unsafe impl Send for Range {}

impl Drop for Range {
    fn drop(&mut self) {
        // SAFETY: the range is this value's own, with everything mapped in it.
        unsafe { libc::munmap(self.base.cast(), self.len as usize) };
    }
}

/// A mapping of `len` bytes that reaches nothing, at `at` in place of what is there, or anywhere
/// the host chooses with `at` null.
///
/// # Safety
/// The `len` bytes at `at`, when it is not null, are the caller's to replace.
unsafe fn nothing(at: *mut u8, len: u64) -> io::Result<*mut u8> {
    let fixed = if at.is_null() { 0 } else { libc::MAP_FIXED };
    // SAFETY: the caller's contract.
    let mapped = unsafe {
        libc::mmap(
            at.cast(),
            len as usize,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE | fixed,
            -1,
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(mapped.cast())
}

impl Range {
    fn reserve(len: u64) -> io::Result<Range> {
        // SAFETY: a new range anywhere the host chooses.
        let base = unsafe { nothing(std::ptr::null_mut(), len)? };
        Ok(Range { base, len })
    }

    /// Where the `length` bytes at `offset` are, when they are inside the range.
    fn place(&self, offset: u64, length: u64) -> io::Result<*mut u8> {
        match offset.checked_add(length) {
            // SAFETY: inside the range.
            Some(end) if end <= self.len => Ok(unsafe { self.base.add(offset as usize) }),
            _ => Err(io::Error::other("the memory lies outside the reservation")),
        }
    }

    /// Maps the `length` bytes of `file` from byte `from` at `offset`.
    fn map(&self, offset: u64, file: BorrowedFd<'_>, from: u64, length: u64) -> io::Result<()> {
        let at = self.place(offset, length)?;
        // SAFETY: inside this value's range, where nothing uses what was there: the kernel lends
        // memory only for an offset the renderer has nothing at.
        let mapped = unsafe {
            libc::mmap(
                at.cast(),
                length as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_FIXED,
                file.as_raw_fd(),
                from as libc::off_t,
            )
        };
        if mapped == libc::MAP_FAILED {
            let error = io::Error::last_os_error();
            // A mapping in place of another that fails may have taken the old one away: another
            // part of this process must not get the addresses.
            let _ = self.unmap(offset, length);
            return Err(error);
        }
        Ok(())
    }

    /// Has the `length` bytes at `offset` reach nothing again.
    fn unmap(&self, offset: u64, length: u64) -> io::Result<()> {
        let at = self.place(offset, length)?;
        // SAFETY: inside this value's range; the renderer holds nothing of it any more.
        unsafe { nothing(at, length) }.map(drop)
    }
}

/// How many bytes the file of `memory` has: whole pieces of the kernel's memory.
fn file_bytes(memory: &Pieces) -> u64 {
    (memory.len() as u64).next_multiple_of(SHARED_PIECE)
}

/// The reservations of one table a guest kernel lent, with its files mapped in them.
pub struct Files {
    table: Range,
    slots: Range,
    window: Range,
    /// The pieces of the window mapped now, by offset: their lengths. Held for as long as what is
    /// mapped in the window changes.
    pieces: Mutex<BTreeMap<u64, u64>>,
}

// SAFETY: plain addresses, which stay where they are for as long as this lives. The allocator
// asks for a unit and drops it one after the other, and `pieces` orders the window's.
unsafe impl Sync for Files {}

impl Files {
    fn pieces(&self) -> MutexGuard<'_, BTreeMap<u64, u64>> {
        self.pieces.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn map_table(&self, unit: u64, memory: &Pieces) -> io::Result<()> {
        if file_bytes(memory) != TABLE_UNIT_BYTES {
            return Err(io::Error::other(
                "the kernel lent a unit of the table of another size",
            ));
        }
        let file = memory.file();
        (self.table).map(unit * UNIT_TABLE_BYTES, file, 0, UNIT_TABLE_BYTES)?;
        let slots = (self.slots).map(
            unit * UNIT_SLOT_BYTES,
            file,
            UNIT_TABLE_BYTES,
            UNIT_SLOT_BYTES,
        );
        if slots.is_err() {
            let _ = (self.table).unmap(unit * UNIT_TABLE_BYTES, UNIT_TABLE_BYTES);
        }
        slots
    }
}

impl Reservations for Files {
    fn lent(window: &DataWindow, first: Pieces) -> io::Result<Self> {
        let units = table_units_max(window);
        let files = Files {
            table: Range::reserve(units * UNIT_TABLE_BYTES)?,
            slots: Range::reserve(units * UNIT_SLOT_BYTES)?,
            window: Range::reserve(window.window_bytes)?,
            pieces: Mutex::default(),
        };
        files.map_table(0, &first)?;
        // The kernel lends only memory nobody has touched, which reads as zeros and takes memory as
        // it is touched: nothing is cleared here, which would touch the whole unit.
        // SAFETY: the first unit's part of the table, mapped above and written by nobody else
        // yet: the kernel waits for the renderer to say the header is there.
        let header =
            unsafe { std::slice::from_raw_parts_mut(files.table.base, UNIT_TABLE_BYTES as usize) };
        if !write_grants_header(header, new_region_id(), window.window_bytes, 0) {
            return Err(io::Error::other(
                "the grants table has no room for its header",
            ));
        }
        Ok(files)
    }

    fn table(&self) -> (*mut u8, u64) {
        (self.table.base, self.table.len)
    }

    fn slots(&self) -> (*mut u8, u64) {
        (self.slots.base, self.slots.len)
    }

    fn window(&self) -> (*mut u8, u64) {
        (self.window.base, self.window.len)
    }

    fn map_piece(&self, offset: u64, length: u64, parts: Vec<(u64, Pieces)>) -> io::Result<()> {
        let mut pieces = self.pieces();
        for (at, memory) in parts {
            let bytes = file_bytes(&memory);
            let fits = at >= offset
                && (at.checked_add(bytes)).is_some_and(|end| end <= offset.saturating_add(length));
            let mapped = if fits {
                self.window.map(at, memory.file(), 0, bytes)
            } else {
                Err(io::Error::other("a part of the piece lies outside it"))
            };
            if let Err(error) = mapped {
                let _ = self.window.unmap(offset, length);
                return Err(error);
            }
        }
        pieces.insert(offset, length);
        Ok(())
    }

    fn unmap_piece(&self, offset: u64) {
        let mut pieces = self.pieces();
        if let Some(length) = pieces.remove(&offset) {
            let _ = self.window.unmap(offset, length);
        }
    }

    fn map_unit(&self, unit: u64, memory: Pieces) -> io::Result<()> {
        self.map_table(unit, &memory)
    }

    fn unmap_unit(&self, unit: u64) {
        let _ = (self.table).unmap(unit * UNIT_TABLE_BYTES, UNIT_TABLE_BYTES);
        let _ = (self.slots).unmap(unit * UNIT_SLOT_BYTES, UNIT_SLOT_BYTES);
    }
}
