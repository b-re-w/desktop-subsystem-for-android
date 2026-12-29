//! A program's heap whose blocks are overwritten with zeros as they are let go of, once the program
//! asked for that ([`begin`]).
//!
//! A host process of the guest's that is one program's and then the next one's has nothing of the
//! first in what the heap keeps for its next blocks. Until [`begin`] this is the heap below it as it is,
//! and costs a look at one word for each block.

#[cfg(windows)]
use crate::blocks_heap::Blocks as System;
#[cfg(not(windows))]
use std::alloc::System;
use std::alloc::{GlobalAlloc, Layout};
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
pub use crate::blocks_heap::keeps_spare;

static ON: AtomicBool = AtomicBool::new(false);
/// A block was overwritten, so the program's heap is this one.
static WIPED: AtomicBool = AtomicBool::new(false);

/// The heap below, which is the system's or on Windows one of the program's own blocks, and which
/// the program names as its own with `#[global_allocator]`.
pub struct Wipes;

// SAFETY: every block is the system allocator's, with what the caller gave. One is only written to while
// it is the caller's, inside its length.
unsafe impl GlobalAlloc for Wipes {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if ON.load(Ordering::Relaxed) {
            // SAFETY: the block is there until the call below, and this long.
            unsafe { wipe(at, layout.size()) };
        }
        // SAFETY: the caller's contract.
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if !ON.load(Ordering::Relaxed) {
            // SAFETY: the caller's contract.
            return unsafe { System.realloc(at, layout, size) };
        }
        // The system's own way may move the block, or cut it, and leave what was there.
        // SAFETY: the caller's contract: the size is not 0 and fits the alignment. Both blocks are as
        // long as what is copied, and not the same.
        unsafe {
            let next = self.alloc(Layout::from_size_align_unchecked(size, layout.align()));
            if !next.is_null() {
                next.copy_from_nonoverlapping(at, layout.size().min(size));
                self.dealloc(at, layout);
            }
            next
        }
    }
}

/// # Safety
///
/// The `len` bytes from `at` are the caller's to write.
unsafe fn wipe(at: *mut u8, len: usize) {
    // SAFETY: the caller's contract.
    unsafe { at.write_bytes(0, len) };
    // Whoever reads the block next is nobody the compiler sees.
    black_box(at);
    WIPED.store(true, Ordering::Relaxed);
}

/// Has every block that is let go of from now on be overwritten first. `false` when the program's heap
/// is not [`Wipes`], and nothing is.
pub fn begin() -> bool {
    ON.store(true, Ordering::Relaxed);
    drop(black_box(Box::new(black_box(1u8))));
    WIPED.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr23_a_block_that_is_let_go_of_has_nothing_left_in_it() {
        let mut block = [7u8; 100];
        // SAFETY: the bytes are this test's own.
        unsafe { wipe(block[10..90].as_mut_ptr(), 80) };
        assert!(block[10..90].iter().all(|&byte| byte == 0));
        assert_eq!((block[9], block[90]), (7, 7));
    }

    #[test]
    fn x_fr23_a_heap_that_overwrites_serves_as_the_systems() {
        ON.store(true, Ordering::Relaxed);
        let layout = Layout::from_size_align(1000, 16).unwrap();
        // SAFETY: each block is used inside its length and freed once with the layout it has.
        unsafe {
            let block = Wipes.alloc_zeroed(layout);
            assert!(!block.is_null() && *block.add(999) == 0);
            block.write_bytes(9, 1000);
            let longer = Wipes.realloc(block, layout, 5000);
            assert!(std::slice::from_raw_parts(longer, 1000)
                .iter()
                .all(|&it| it == 9));
            let layout = Layout::from_size_align(5000, 16).unwrap();
            let shorter = Wipes.realloc(longer, layout, 10);
            assert_eq!(std::slice::from_raw_parts(shorter, 10), [9; 10]);
            Wipes.dealloc(shorter, Layout::from_size_align(10, 16).unwrap());
        }
        assert!(WIPED.load(Ordering::Relaxed));
    }
}
