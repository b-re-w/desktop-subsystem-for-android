//! Pieces of a pool side by side on Windows: one placeholder for all of them, cut into one for
//! each piece, and a view of the piece's own section put in place of each.

use crate::{Pool, VIEW};
use std::io::{Error, ErrorKind, Result};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Memory::{
    MapViewOfFile3, UnmapViewOfFile, VirtualAlloc2, VirtualFree, MEMORY_MAPPED_VIEW_ADDRESS,
    MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE,
    MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub(super) struct View {
    base: *mut u8,
    /// How many pieces have a view of the section; the placeholders of the rest are still there.
    shown: usize,
    pieces: usize,
}

// SAFETY: the view is raw memory reached through pointers its users answer for.
unsafe impl Send for View {}
// SAFETY: as above.
unsafe impl Sync for View {}

impl View {
    pub(super) fn new(pool: &Pool, pieces: &[u64]) -> Result<Self> {
        // Each piece of the pool is a section of its own, which this process has while the
        // kernel uses the piece. A view keeps its section's pages even after the pool closes it.
        let sections = pieces
            .iter()
            .map(|&piece| {
                pool.piece(piece)
                    .map(|(section, _)| section)
                    .ok_or_else(|| {
                        Error::new(ErrorKind::NotFound, "a piece of the pool has no memory yet")
                    })
            })
            .collect::<Result<Vec<usize>>>()?;
        Self::sections(&sections, PAGE_READWRITE)
    }

    /// Views of `sections`, each [`VIEW`] bytes, side by side, with the access `protect`. The
    /// sections stay the caller's: the views keep their pages after the caller closes them.
    pub(super) fn sections(sections: &[usize], protect: u32) -> Result<Self> {
        let pieces = sections;
        let piece = VIEW as usize;
        // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
        let base: *mut u8 = unsafe {
            VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                pieces.len() * piece,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            )
        }
        .cast();
        if base.is_null() {
            return Err(Error::last_os_error());
        }
        let mut view = Self {
            base,
            shown: 0,
            pieces: pieces.len(),
        };
        for (index, &section) in pieces.iter().enumerate() {
            // SAFETY: inside the range made above.
            let at = unsafe { base.add(index * piece) };
            // The last piece is what is left of the placeholder, already of its own size.
            if index + 1 < pieces.len() {
                // SAFETY: the rest of the range from here is one placeholder.
                if unsafe { VirtualFree(at.cast(), piece, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) }
                    == 0
                {
                    return Err(Error::last_os_error());
                }
            }
            // SAFETY: `section` is a section of one piece's size, open while this runs (the view
            // keeps it after), and `at` is a placeholder of exactly one piece.
            let mapped = unsafe {
                MapViewOfFile3(
                    section as HANDLE,
                    GetCurrentProcess(),
                    at.cast(),
                    0,
                    piece,
                    MEM_REPLACE_PLACEHOLDER,
                    protect,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if mapped.Value.is_null() {
                return Err(Error::last_os_error());
            }
            view.shown += 1;
        }
        Ok(view)
    }

    pub(super) fn base(&self) -> *mut u8 {
        self.base
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let piece = VIEW as usize;
        for index in 0..self.pieces {
            // SAFETY: the range is this value's own: a view of a piece where one was shown, and a
            // placeholder where none was, which the view's addresses are released with.
            unsafe {
                let at = self.base.add(index * piece);
                if index < self.shown {
                    UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: at.cast() });
                } else {
                    VirtualFree(at.cast(), 0, MEM_RELEASE);
                }
            }
        }
    }
}
