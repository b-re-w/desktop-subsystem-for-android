//! What this process's heap keeps of the computer's memory: that of a guest process's host
//! process, of the kernel's, or of a program that has windows.
//!
//! Windows keeps what a heap's blocks gave up for the next ones: some of each size it has seen,
//! and up to about 4 MiB of whole pages. A process that rests has no next ones for a long time.
//!
//! That is the heap of x86_64. On ARM64 a process has Windows' other kind, the segment heap, which
//! gives back by itself what it kept, about a second after its blocks were freed. What it has for
//! each MiB of addresses that blocks were ever in, some 14 KiB, it never gives back.

use crate::blocks_heap;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Memory::{
    GetProcessHeap, HeapCompact, HeapOptimizeResources, HeapSetInformation, HeapSummary,
    HEAP_SUMMARY,
};
use windows_sys::Win32::System::SystemServices::{
    HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
};

/// Keeps the program's own blocks from now on in a heap without containers ([`blocks_heap`]), in a program
/// whose heap is [`crate::wiped_heap::Wipes`]. In any other nothing changes.
pub fn without_containers() {
    blocks_heap::begin();
}

/// Gives the host back what this process's heap keeps and has no block in. On ARM64 those are the
/// pages of large blocks, and the heap itself has those of small ones follow. It takes less than a
/// tenth of a millisecond, for which a thread that asks for a block waits.
pub fn give_back() {
    // SAFETY: the call takes nothing, and the heap is there for as long as the process.
    unsafe { give_back_of(GetProcessHeap()) };
    if let Some(heap) = blocks_heap::made() {
        // SAFETY: the heap has a lock, and is there for as long as the process.
        unsafe { HeapCompact(heap, 0) };
    }
}

/// Gives the host back the whole pages of this process's heap that no block is in, and leaves the
/// heap what it keeps of each size for the next blocks.
///
/// Only the process's own heap: a library may have made its heap without a lock, which another
/// thread that compacts it breaks.
pub fn compact() {
    // SAFETY: the process's own heap has one thread at a time in it, so this waits for its lock as
    // an allocation does.
    unsafe { HeapCompact(GetProcessHeap(), 0) };
}

/// How many bytes this process's heap has of the host, those that no block is in among them.
pub fn committed() -> u64 {
    takes().1 as u64
}

/// How many bytes the blocks of this process's heap have, and how many the heap has of the host,
/// with those of the program's own blocks where they have a heap of their own ([`blocks_heap`]).
/// Zeros when the host does not say.
pub fn takes() -> (usize, usize) {
    // SAFETY: the call takes nothing.
    let (blocks, held) = takes_of(unsafe { GetProcessHeap() });
    let own = blocks_heap::made().map_or((0, 0), takes_of);
    (blocks + own.0, held + own.1)
}

/// [`takes`] for `heap`, which is there for as long as the process.
pub(crate) fn takes_of(heap: HANDLE) -> (usize, usize) {
    let told = summary(heap);
    (told.cbAllocated, told.cbCommitted)
}

/// How many bytes of addresses `heap` has, 0 when the host does not say.
pub(crate) fn reserved(heap: HANDLE) -> usize {
    summary(heap).cbReserved
}

/// What the host says of `heap`, which is there for as long as the process: zeros when it says nothing.
fn summary(heap: HANDLE) -> HEAP_SUMMARY {
    // SAFETY: zeros are a value of the structure, which the call fills, and the heap is there.
    unsafe {
        let mut told: HEAP_SUMMARY = std::mem::zeroed();
        told.cb = size_of::<HEAP_SUMMARY>() as u32;
        match HeapSummary(heap, 0, &mut told) {
            0 => std::mem::zeroed(),
            _ => told,
        }
    }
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
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Memory::{
        HeapAlloc, HeapCreate, HeapDestroy, HeapFree, HEAP_NO_SERIALIZE,
    };

    #[test]
    fn nfr1_a_heap_that_is_compacted_serves_as_before() {
        let kept = vec![7u8; 100];
        drop(vec![1u8; 300 << 10]);
        compact();
        assert_eq!(kept, [7; 100]);
        let (blocks, committed) = takes();
        assert!(
            blocks >= 100 && committed >= blocks,
            "{blocks} of {committed}"
        );
    }

    #[test]
    fn nfr1_compacting_leaves_a_librarys_heap_alone() {
        // SAFETY: the heap is this test's own, only this thread is in it, and every block of it
        // is freed once.
        unsafe {
            let heap = HeapCreate(HEAP_NO_SERIALIZE, 0, 0);
            assert!(!heap.is_null());
            let blocks: Vec<_> = (0..300).map(|_| HeapAlloc(heap, 0, 64 << 10)).collect();
            for block in blocks {
                assert!(!block.is_null());
                HeapFree(heap, 0, block);
            }
            let committed = || {
                let mut told: HEAP_SUMMARY = std::mem::zeroed();
                told.cb = size_of::<HEAP_SUMMARY>() as u32;
                assert_ne!(HeapSummary(heap, 0, &mut told), 0);
                told.cbCommitted
            };
            let before = committed();
            assert!(before > 1 << 20, "the heap keeps {before} bytes");
            compact();
            assert_eq!(committed(), before);
            HeapDestroy(heap);
        }
    }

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
            const COUNT: usize = 300;
            for size in [256, 4096, 64 << 10] {
                let blocks: Vec<_> = (0..COUNT).map(|_| HeapAlloc(heap, 0, size)).collect();
                for block in blocks {
                    assert!(!block.is_null());
                    HeapFree(heap, 0, block);
                }
            }
            let before = committed();
            assert!(before > 1 << 20, "the heap keeps {before} bytes");
            give_back_of(heap);
            // The segment heap keeps up to 16 KiB for each MiB that blocks were in, and gives back
            // the pages of small ones when nobody used them for about a second. The other heap
            // has given back all of it here.
            let small = COUNT * (256 + 4096);
            let records = (64 << 10) + (small + COUNT * (64 << 10)) / 64;
            let after = committed();
            assert!(
                after <= records + small,
                "it still keeps {after} of {before} bytes"
            );
            let since = Instant::now();
            while committed() > records {
                assert!(
                    since.elapsed() < Duration::from_secs(20),
                    "it goes on keeping {} of {before} bytes",
                    committed()
                );
                std::thread::sleep(Duration::from_millis(50));
            }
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
