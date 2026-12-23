//! Which of the kernel's pages live in the memory of a guest process, and where.
//!
//! The kernel hands a process pages of its own physical memory, which every process of the
//! guest shares. The host may put a page that one process alone uses into that process's own
//! memory instead. The kernel still counts it as the page it handed out, and has to know one
//! thing of it: before it touches what is in the page itself, or lets another process have it,
//! the page has to be brought back.
//!
//! So there is an entry for each page, which the kernel reads without a call. It writes one
//! thing there: that a page is new and is to read as zeros, instead of writing the zeros. Only
//! then can the page go to a process without ever taking memory here.

use dsx_memory::PAGE;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The entry of a page the kernel handed out as zeros and wrote nothing to, in the kernel's
/// `asm/host.h` as `HOSTED_PAGE_NEW`.
const NEW: u64 = u64::MAX;
// An entry is the number of the space, 0 for none, and the address the process has the page at.
const ENTRY: usize = 2;
// Entries are looked through by the part, and only those parts where one was written: the host
// gives the others no memory.
const PART: u64 = 512;

/// Where the bytes of one page are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// In the kernel's memory.
    Kernel,
    /// Nowhere yet: they are zeros.
    New,
    /// In the memory of the process of `space`, which has or had the page at `guest`.
    Space { space: u64, guest: u64 },
}

/// The entries of all pages of a kernel's memory.
pub struct Owners {
    entries: Box<[AtomicU64]>,
    written: Box<[AtomicBool]>,
}

impl Owners {
    /// Entries for `len` bytes of memory: each page is in the kernel's.
    pub fn new(len: u64) -> Self {
        let pages = len.div_ceil(PAGE);
        // Zeroed memory from the host, which it gives as it is touched.
        let zeros = Box::into_raw(vec![0u64; pages as usize * ENTRY].into_boxed_slice());
        Self {
            // SAFETY: the words are this function's alone, and an atomic word is laid out as a
            // plain one.
            entries: unsafe { Box::from_raw(zeros as *mut [AtomicU64]) },
            written: (0..pages.div_ceil(PART))
                .map(|_| AtomicBool::new(false))
                .collect(),
        }
    }

    /// Where the kernel finds the entries: two words for each page, from the first page on.
    pub fn address(&self) -> u64 {
        self.entries.as_ptr() as u64
    }

    fn word(&self, at: u64, word: usize) -> &AtomicU64 {
        &self.entries[(at / PAGE) as usize * ENTRY + word]
    }

    /// Where the bytes of the page at `at` are.
    pub fn of(&self, at: u64) -> Owner {
        match self.word(at, 0).load(Ordering::Acquire) {
            0 => Owner::Kernel,
            NEW => Owner::New,
            space => Owner::Space {
                space,
                guest: self.word(at, 1).load(Ordering::Relaxed),
            },
        }
    }

    /// Says where the bytes of the page at `at` are from now on.
    pub fn set(&self, at: u64, owner: Owner) {
        let space = match owner {
            Owner::Kernel => 0,
            Owner::New => NEW,
            Owner::Space { space, guest } => {
                assert!(space != 0 && space != NEW);
                self.word(at, 1).store(guest, Ordering::Relaxed);
                self.written[(at / PAGE / PART) as usize].store(true, Ordering::Relaxed);
                space
            }
        };
        self.word(at, 0).store(space, Ordering::Release);
    }

    /// The pages that are in the memory of the process of `space`.
    pub fn held_by(&self, space: u64) -> Vec<u64> {
        let pages = (self.entries.len() / ENTRY) as u64;
        (0..pages.div_ceil(PART))
            .filter(|&part| self.written[part as usize].load(Ordering::Relaxed))
            .flat_map(|part| part * PART..((part + 1) * PART).min(pages))
            .map(|page| page * PAGE)
            .filter(|&at| self.word(at, 0).load(Ordering::Acquire) == space)
            .collect()
    }

    /// Writes to `pages` where the first pages from byte `from` on are, in order, whose bytes are
    /// in the memory of a process, whichever, and returns how many: with fewer than there is room
    /// for, there are no more.
    pub fn away_from(&self, from: u64, pages: &mut [u64]) -> usize {
        let end = (self.entries.len() / ENTRY) as u64;
        let (mut page, mut count) = (from.div_ceil(PAGE), 0);
        while page < end && count < pages.len() {
            if !self.written[(page / PART) as usize].load(Ordering::Relaxed) {
                page = (page / PART + 1) * PART;
                continue;
            }
            if self.is_away(page * PAGE) {
                pages[count] = page * PAGE;
                count += 1;
            }
            page += 1;
        }
        count
    }

    /// How many bytes of the `length` from `at` are in the memory of a process.
    pub fn away_in(&self, at: u64, length: u64) -> u64 {
        (at / PAGE..(at + length).div_ceil(PAGE))
            .filter(|page| self.is_away(page * PAGE))
            .count() as u64
            * PAGE
    }

    fn is_away(&self, at: u64) -> bool {
        matches!(self.of(at), Owner::Space { .. })
    }
}
