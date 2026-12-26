//! Which places in the kernel's process hold its heap, for a kernel made to be tested.
//!
//! The heap's own lists say how large its blocks are and not whose. So from [`start`] on, every
//! block of 1 KiB and more that this program asks for is noted with the calls that led to it, and
//! [`say`] names the places that hold the most. A smaller one is not looked at. Blocks of the
//! host's libraries never come through here: they are what the heap has beyond these.
//!
//! The notes are in memory of their own that is there for as long as the program, since whoever
//! notes a block may not ask for one.

use dsx_base::wiped_heap::Wipes;
use std::alloc::{GlobalAlloc, Layout};
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

const SMALLEST: usize = 1024;
/// How many blocks are noted at once at most, a power of two. The next one is only counted.
const BLOCKS: usize = 16384;
const SITES: usize = 1024;
/// How many calls name a place. Those of the allocator itself come first and are left out.
const CALLS: usize = 14;
const OWN_CALLS: u32 = 2;
/// How many places are said.
const SAID: usize = 40;

static ON: AtomicBool = AtomicBool::new(false);
static NOTES: Mutex<Notes> = Mutex::new(Notes::new());

struct Noting;

#[global_allocator]
static NOTING: Noting = Noting;

// SAFETY: every call is that of what the heap is without this, with what the caller gave; the notes beside it touch
// no block.
unsafe impl GlobalAlloc for Noting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract.
        came(unsafe { Wipes.alloc(layout) }, layout.size())
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract.
        came(unsafe { Wipes.alloc_zeroed(layout) }, layout.size())
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // First: once it is freed another thread may have the same place.
        goes(at, layout.size());
        // SAFETY: the caller's contract.
        unsafe { Wipes.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let before = goes(at, layout.size());
        // SAFETY: the caller's contract.
        let now = unsafe { Wipes.realloc(at, layout, size) };
        if now.is_null() {
            // The block is where it was.
            if let Some(note) = before {
                notes().put(note);
            }
            return now;
        }
        came(now, size)
    }
}

/// Notes blocks from now on. Those that are there already stay unknown.
pub fn start() {
    ON.store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy)]
struct Note {
    /// Where the block is, 0 for no note.
    at: usize,
    size: usize,
    site: usize,
}

#[derive(Clone, Copy)]
struct Site {
    calls: [usize; CALLS],
    blocks: usize,
    bytes: usize,
}

struct Notes {
    /// Each at the first free place from where its address says, round the end.
    blocks: [Note; BLOCKS],
    held: usize,
    sites: [Site; SITES],
    known: usize,
    /// Blocks there was no room to note, ever.
    missed: usize,
}

impl Notes {
    const fn new() -> Self {
        Self {
            blocks: [Note {
                at: 0,
                size: 0,
                site: 0,
            }; BLOCKS],
            held: 0,
            sites: [Site {
                calls: [0; CALLS],
                blocks: 0,
                bytes: 0,
            }; SITES],
            known: 0,
            missed: 0,
        }
    }

    fn first(at: usize) -> usize {
        ((at as u64 >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize % BLOCKS
    }

    fn site(&mut self, calls: [usize; CALLS]) -> Option<usize> {
        if let Some(site) = (self.sites[..self.known].iter()).position(|it| it.calls == calls) {
            return Some(site);
        }
        let site = self.known;
        self.sites.get_mut(site)?.calls = calls;
        self.known += 1;
        Some(site)
    }

    fn put(&mut self, note: Note) {
        // One place stays free, which every search ends at.
        if self.held + 1 == BLOCKS {
            self.missed += 1;
            return;
        }
        let mut place = Self::first(note.at);
        while self.blocks[place].at != 0 {
            place = (place + 1) % BLOCKS;
        }
        self.blocks[place] = note;
        self.held += 1;
        self.sites[note.site].blocks += 1;
        self.sites[note.site].bytes += note.size;
    }

    fn take(&mut self, at: usize) -> Option<Note> {
        let mut place = Self::first(at);
        while self.blocks[place].at != at {
            if self.blocks[place].at == 0 {
                return None;
            }
            place = (place + 1) % BLOCKS;
        }
        let taken = self.blocks[place];
        // Those after it that a search would not reach past the free place move into it.
        let mut next = (place + 1) % BLOCKS;
        while self.blocks[next].at != 0 {
            let first = Self::first(self.blocks[next].at);
            if (next + BLOCKS - first) % BLOCKS >= (next + BLOCKS - place) % BLOCKS {
                self.blocks[place] = self.blocks[next];
                place = next;
            }
            next = (next + 1) % BLOCKS;
        }
        self.blocks[place].at = 0;
        self.held -= 1;
        self.sites[taken.site].blocks -= 1;
        self.sites[taken.site].bytes -= taken.size;
        Some(taken)
    }
}

/// Nobody who holds this may ask for a block or let go of one.
fn notes() -> MutexGuard<'static, Notes> {
    NOTES.lock().unwrap_or_else(|held| held.into_inner())
}

fn came(at: *mut u8, size: usize) -> *mut u8 {
    if size >= SMALLEST && !at.is_null() && ON.load(Ordering::Relaxed) {
        let mut calls = [0usize; CALLS];
        // SAFETY: there is room for as many calls as it is told of.
        unsafe {
            RtlCaptureStackBackTrace(
                OWN_CALLS,
                CALLS as u32,
                calls.as_mut_ptr().cast(),
                std::ptr::null_mut(),
            )
        };
        let mut notes = notes();
        match notes.site(calls) {
            Some(site) => notes.put(Note {
                at: at as usize,
                size,
                site,
            }),
            None => notes.missed += 1,
        }
    }
    at
}

fn goes(at: *mut u8, size: usize) -> Option<Note> {
    if size < SMALLEST || !ON.load(Ordering::Relaxed) {
        return None;
    }
    notes().take(at as usize)
}

/// The places that hold the most, a line each: how much in how many blocks, and the calls, the
/// innermost first, as how far each is from where the program begins.
pub fn say() -> String {
    // SAFETY: no name asks for the program itself, which is there as long as this runs.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    // Before the notes are held.
    let mut sites: Vec<Site> = Vec::with_capacity(SITES);
    let (blocks, missed) = {
        let notes = notes();
        sites.extend_from_slice(&notes.sites[..notes.known]);
        (notes.held, notes.missed)
    };
    sites.retain(|site| site.blocks > 0);
    sites.sort_unstable_by_key(|site| std::cmp::Reverse(site.bytes));
    let all: usize = sites.iter().map(|site| site.bytes).sum();
    let mut said = format!(
        "heap: this program's blocks of 1 KiB and more: {} KiB in {blocks} blocks of {} places, and {missed} were not noted",
        all >> 10,
        sites.len()
    );
    for site in sites.iter().take(SAID) {
        let _ = write!(
            said,
            "\nheap: {} KiB in {} blocks from",
            site.bytes >> 10,
            site.blocks
        );
        for &call in site.calls.iter().take_while(|&&call| call != 0) {
            let _ = write!(said, " {:#x}", call.wrapping_sub(base));
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(at: usize, site: usize) -> Note {
        Note { at, size: 10, site }
    }

    #[test]
    fn nfr1_the_notes_of_the_heap_say_what_each_place_holds() {
        let mut notes = Box::new(Notes::new());
        let (one, two) = (
            notes.site([1; CALLS]).unwrap(),
            notes.site([2; CALLS]).unwrap(),
        );
        assert_eq!(notes.site([1; CALLS]), Some(one));
        // Blocks whose notes want the same few places, let go of in another order.
        let wanted = Notes::first(16);
        let same: Vec<usize> = (1..)
            .map(|number| number * 16)
            .filter(|&at| (Notes::first(at) + BLOCKS - wanted) % BLOCKS < 3)
            .take(9)
            .collect();
        for (number, &at) in same.iter().enumerate() {
            notes.put(note(at, if number % 2 == 0 { one } else { two }));
        }
        assert_eq!((notes.sites[one].blocks, notes.sites[two].bytes), (5, 40));
        for &at in [4, 0, 8, 2, 6, 1, 3, 7, 5].map(|number| &same[number]) {
            assert_eq!(notes.take(at).map(|it| it.at), Some(at));
            assert!(notes.take(at).is_none());
        }
        assert_eq!((notes.held, notes.sites[one].bytes), (0, 0));
        assert!(notes.blocks.iter().all(|it| it.at == 0));
    }

    #[test]
    fn nfr1_a_large_block_is_named_with_the_calls_that_led_to_it() {
        start();
        let block = std::hint::black_box(vec![1u8; 3 << 20]);
        let at = block.as_ptr() as usize;
        let noted = notes().take(at).expect("the block has a note");
        assert_eq!(noted.size, 3 << 20);
        notes().put(noted);
        assert!(say().contains("\nheap: 3072 KiB in 1 blocks from 0x"));
        drop(block);
        assert!(notes().take(at).is_none());
    }
}
