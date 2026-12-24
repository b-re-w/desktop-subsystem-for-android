//! What the heap of a guest process's host process keeps of the computer's memory.
//!
//! Windows keeps what a heap's blocks gave up for the next ones: some of each size it has seen,
//! and up to about 4 MiB of whole pages. A process that rests has no next ones for a long time.

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Memory::{
    GetProcessHeap, HeapCompact, HeapOptimizeResources, HeapSetInformation,
};
use windows_sys::Win32::System::SystemServices::{
    HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
};

/// Gives the host back what this process's heap keeps and has no block in. It takes less than a
/// tenth of a millisecond, for which a thread that asks for a block waits.
pub fn give_back() {
    // SAFETY: the call takes nothing, and the heap is there for as long as the process.
    unsafe { give_back_of(GetProcessHeap()) };
}

/// # Safety
///
/// `heap` is a heap of this process.
unsafe fn give_back_of(heap: HANDLE) {
    let what = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
        Flags: 0,
    };
    // First what it keeps by size, which is then among the free pages the second gives back. One
    // that fails leaves the heap as it was, which only takes memory.
    // SAFETY: the caller's contract, and the structure lives across the call, which takes its size.
    unsafe {
        HeapSetInformation(
            heap,
            HeapOptimizeResources,
            (&raw const what).cast(),
            size_of_val(&what),
        );
        HeapCompact(heap, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        HeapAlloc, HeapCreate, HeapDestroy, HeapFree, HeapSummary, HEAP_SUMMARY,
    };

    #[test]
    fn nfr1_a_heap_gives_back_what_no_block_is_in() {
        // SAFETY: the heap is this test's own, and every block of it is freed once.
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());
            let committed = || {
                let mut told: HEAP_SUMMARY = std::mem::zeroed();
                told.cb = size_of::<HEAP_SUMMARY>() as u32;
                assert_ne!(HeapSummary(heap, 0, &mut told), 0);
                told.cbCommitted
            };
            let kept = HeapAlloc(heap, 0, 100).cast::<u8>();
            kept.write_bytes(7, 100);
            for size in [256, 4096, 64 << 10] {
                let blocks: Vec<_> = (0..300).map(|_| HeapAlloc(heap, 0, size)).collect();
                for block in blocks {
                    assert!(!block.is_null());
                    HeapFree(heap, 0, block);
                }
            }
            let before = committed();
            assert!(before > 1 << 20, "the heap keeps {before} bytes");
            give_back_of(heap);
            let after = committed();
            assert!(
                after < 256 << 10,
                "it still keeps {after} of {before} bytes"
            );
            assert_eq!(std::slice::from_raw_parts(kept, 100), [7; 100]);
            // It serves as before, and has nothing to give back a second time.
            let again = HeapAlloc(heap, 0, 4096);
            assert!(!again.is_null());
            give_back_of(heap);
            HeapFree(heap, 0, again);
            HeapDestroy(heap);
        }
    }
}
