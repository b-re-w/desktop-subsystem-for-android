//! Pieces of a pool side by side on macOS: one range of addresses for all of them, and in it a
//! second mapping of each piece the pool has there. The pages are the piece's, so the kernel, the
//! guest processes and this view all have the same ones, and none is touched by this. A piece stays
//! for this view as long as the view lives, also when the pool gives it back.

use crate::mach;
use crate::{Pool, VIEW};
use std::io::Result;

pub(super) struct View {
    pub(super) base: *mut u8,
    pub(super) len: usize,
}

// SAFETY: the view is raw memory reached through pointers its users answer for.
unsafe impl Send for View {}
// SAFETY: as above.
unsafe impl Sync for View {}

impl View {
    pub(super) fn new(pool: &Pool, pieces: &[u64]) -> Result<Self> {
        let piece = VIEW as usize;
        let len = pieces.len() * piece;
        // From here the range is the value's, and goes with it on failure.
        let view = Self {
            base: mach::reserve(len as u64)?,
            len,
        };
        let access = mach::VM_PROT_READ | mach::VM_PROT_WRITE;
        for (index, &at) in pieces.iter().enumerate() {
            // Its pages take no memory until they are touched, here or in the pool.
            pool.commit(at, VIEW)?;
            // SAFETY: one piece of the range taken above.
            unsafe {
                mach::remap_at(view.base.add(index * piece), pool.address(at), VIEW, access)?
            };
        }
        Ok(view)
    }

    pub(super) fn base(&self) -> *mut u8 {
        self.base
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: the range is this value's own, the pieces' mappings with it.
        unsafe { libc::munmap(self.base.cast(), self.len) };
    }
}
