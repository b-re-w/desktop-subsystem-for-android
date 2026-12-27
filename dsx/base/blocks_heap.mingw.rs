//! A heap of this program's own blocks on Windows, for a program that lives long and of which a host
//! runs many: the host process of a guest process.
//!
//! The process's heap has a container for each size of small block it saw often, and one container has
//! room for many blocks of that size. A guest's process has few blocks of many sizes, so most of
//! that room has nothing in it, and it does not go back while one block of the container is
//! there. A heap whose size is fixed makes no containers: its blocks lie side by side, whatever their
//! size, and pages between them go back ([`crate::heap::give_back`]).
//!
//! The size that is fixed is one of addresses. The host gives memory as blocks need it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Memory::{
    HeapAlloc, HeapCreate, HeapDestroy, HeapFree, HeapReAlloc, HEAP_FLAGS, HEAP_ZERO_MEMORY,
};

/// How many bytes of addresses the heap has. What finds no room in them is the process's heap's.
const ADDRESSES: usize = 256 << 20;
/// The largest block that is this heap's. A heap of a fixed size has none of 1 MiB, and large
/// ones are of whole pages in the process's heap too.
const LARGEST: usize = 256 << 10;
/// What every block of a heap is aligned to.
const ALIGNED: usize = 16;

/// The heap, which begins at its handle's address, or null before the first block.
static HEAP: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());
/// How many bytes of addresses it says it has from there on, set before [`HEAP`] is.
static LEN: AtomicUsize = AtomicUsize::new(0);

/// Whether the program asked for the heap ([`begin`]).
static BEGUN: AtomicBool = AtomicBool::new(false);

/// Has the blocks from now on be this heap's. Those that are there stay where they are.
pub(crate) fn begin() {
    BEGUN.store(true, Ordering::Relaxed);
}

/// The heap if there is one yet.
pub(crate) fn made() -> Option<HANDLE> {
    Some(HEAP.load(Ordering::Acquire)).filter(|heap| !heap.is_null())
}

/// The heap, made by whoever asks first, or null when the host has no addresses for it.
fn heap() -> HANDLE {
    if let Some(heap) = made() {
        return heap;
    }
    // SAFETY: plain numbers. The heap has a lock, as threads use it at once.
    let new = unsafe { HeapCreate(0, 0, ADDRESSES) };
    if new.is_null() {
        return new;
    }
    let len = crate::heap::reserved(new).min(ADDRESSES);
    if len == 0 {
        // Nobody could say later which blocks are its.
        // SAFETY: only this thread knows the heap, and it has no block.
        unsafe { HeapDestroy(new) };
        return null_mut();
    }
    // Every thread that makes one is told the same.
    LEN.store(len, Ordering::Relaxed);
    match HEAP.compare_exchange(null_mut(), new, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => new,
        Err(first) => {
            // SAFETY: only this thread knows the heap, and it has no block.
            unsafe { HeapDestroy(new) };
            first
        }
    }
}

/// Whether `at` is a block of this heap.
fn is_here(at: *mut u8) -> bool {
    made()
        .is_some_and(|heap| (at as usize).wrapping_sub(heap as usize) < LEN.load(Ordering::Relaxed))
}

/// This heap, and the process's for what is too large for it or finds no room.
pub(crate) struct Blocks;

impl Blocks {
    /// A block of this heap, or null.
    fn take(layout: Layout, flags: HEAP_FLAGS) -> *mut u8 {
        let fits = layout.size() <= LARGEST && layout.align() <= ALIGNED;
        if !fits || !BEGUN.load(Ordering::Relaxed) {
            return null_mut();
        }
        let heap = heap();
        if heap.is_null() {
            return null_mut();
        }
        // SAFETY: the heap is there for as long as the process.
        let at: *mut u8 = unsafe { HeapAlloc(heap, flags, layout.size()) }.cast();
        if !at.is_null() && !is_here(at) {
            // Nobody could say later that it is this heap's.
            // SAFETY: the block was just made and nobody has it.
            unsafe { HeapFree(heap, 0, at.cast()) };
            return null_mut();
        }
        at
    }
}

// SAFETY: a block is either heap's from its beginning to its end, and where it is says whose. Those of this
// heap are aligned to all that `take` lets through.
unsafe impl GlobalAlloc for Blocks {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match Self::take(layout, 0) {
            // SAFETY: the caller's contract.
            at if at.is_null() => unsafe { System.alloc(layout) },
            at => at,
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        match Self::take(layout, HEAP_ZERO_MEMORY) {
            // SAFETY: the caller's contract.
            at if at.is_null() => unsafe { System.alloc_zeroed(layout) },
            at => at,
        }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract: the block is there, and it goes back to the heap it is of.
        unsafe {
            match is_here(at) {
                true => {
                    HeapFree(heap(), 0, at.cast());
                }
                false => System.dealloc(at, layout),
            }
        }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller's contract, for each call. The two blocks of the copy are not the same one, and
        // both are as long as what is copied.
        unsafe {
            if !is_here(at) {
                return System.realloc(at, layout, size);
            }
            if size <= LARGEST {
                let now = HeapReAlloc(heap(), 0, at.cast(), size);
                if !now.is_null() {
                    return now.cast();
                }
            }
            let now = System.alloc(Layout::from_size_align_unchecked(size, layout.align()));
            if !now.is_null() {
                now.copy_from_nonoverlapping(at, layout.size().min(size));
                self.dealloc(at, layout);
            }
            now
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// The heap is the whole process's, and one of the tests counts what is in it: they take turns.
    static TURN: Mutex<()> = Mutex::new(());

    fn turn() -> MutexGuard<'static, ()> {
        TURN.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).unwrap()
    }

    /// A few blocks of each of many sizes, as a guest's process has.
    #[test]
    fn nfr1_few_blocks_of_many_sizes_take_little_more_than_themselves() {
        let _turn = turn();
        begin();
        let sizes = || (1..=60).flat_map(|size| std::iter::repeat_n(size * 32, 24));
        let (blocks, held) = crate::heap::takes_of(heap());
        // SAFETY: each block is written to inside its length, and is freed once with its layout.
        unsafe {
            let mine: Vec<_> = (sizes().map(|size| (Blocks.alloc(layout(size)), size))).collect();
            for &(at, size) in &mine {
                assert!(is_here(at) && at as usize % ALIGNED == 0);
                at.write_bytes(7, size);
            }
            let (now, holds) = crate::heap::takes_of(heap());
            let (new, takes) = (now - blocks, holds.saturating_sub(held));
            assert!(new >= sizes().sum(), "{new} bytes of blocks");
            assert!(
                takes <= new + new / 4 + (64 << 10),
                "{takes} bytes for {new}"
            );
            for (at, size) in mine {
                Blocks.dealloc(at, layout(size));
            }
        }
    }

    #[test]
    fn nfr1_a_block_keeps_what_is_in_it_from_one_heap_to_the_other() {
        let _turn = turn();
        begin();
        // SAFETY: the block is read and written inside its length, and is freed once.
        unsafe {
            let small = Blocks.alloc_zeroed(layout(100));
            assert!((0..100).all(|byte| *small.add(byte) == 0));
            small.write_bytes(5, 100);
            let large = Blocks.realloc(small, layout(100), LARGEST + 1);
            assert!(!is_here(large));
            assert!((0..100).all(|byte| *large.add(byte) == 5));
            Blocks.dealloc(large, layout(LARGEST + 1));
            let wide = Layout::from_size_align(100, 4096).unwrap();
            let at = Blocks.alloc(wide);
            assert!(!is_here(at) && at as usize % 4096 == 0);
            Blocks.dealloc(at, wide);
        }
    }
}
