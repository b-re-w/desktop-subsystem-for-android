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
//!
//! The table has an entry for every page the kernel could have, and holds memory only for the
//! parts with a page of a process in them. A byte beside it says of each part whether it is
//! there, and nobody touches an entry of one that is not: its pages are the kernel's. A part
//! comes ([`Owners::ready`]) before the first such page is noted in it, and goes
//! ([`Owners::let_go`]) when the kernel gives the host back the free memory it speaks of.

use dsx_memory::table::Table;
use dsx_memory::PAGE;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard};

/// The entry of a page the kernel handed out as zeros and wrote nothing to, in the kernel's
/// `asm/host.h` as `HOSTED_PAGE_NEW`.
const NEW: u64 = u64::MAX;
// An entry is the number of the space, 0 for none, and the address the process has the page at.
const ENTRY: usize = 2;
const ENTRY_BYTES: usize = ENTRY * size_of::<u64>();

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
    entries: Table,
    pages: u64,
    /// 1 for each part that is there. The kernel reads it.
    there: Box<[AtomicU8]>,
    /// How many pages one part speaks of.
    part_pages: u64,
    /// Held while a part comes or goes, and while all of them are looked through.
    changing: Mutex<()>,
}

impl Owners {
    /// Entries for `len` bytes of memory: each page is in the kernel's.
    pub fn new(len: u64) -> Self {
        let pages = len.div_ceil(PAGE);
        Self {
            // Addresses alone: a host that has none left for them could not hold the memory the
            // table speaks of either.
            entries: Table::new(pages as usize * ENTRY_BYTES)
                .expect("the host has no addresses for the table of the kernel's pages"),
            pages,
            there: (0..pages.div_ceil(Self::part_pages()))
                .map(|_| AtomicU8::new(0))
                .collect(),
            part_pages: Self::part_pages(),
            changing: Mutex::new(()),
        }
    }

    fn part_pages() -> u64 {
        (Table::part() / ENTRY_BYTES) as u64
    }

    /// How many bytes of the kernel's memory one part of the table speaks of.
    pub fn part() -> u64 {
        Self::part_pages() * PAGE
    }

    /// Where the kernel finds which parts are there: a byte for each, 0 for one that is not.
    pub fn there(&self) -> u64 {
        self.there.as_ptr() as u64
    }

    /// How many bytes of the table are there.
    pub fn held_bytes(&self) -> u64 {
        let there = (self.there.iter()).filter(|part| part.load(Ordering::Relaxed) != 0);
        (there.count() * Table::part()) as u64
    }

    fn changing(&self) -> MutexGuard<'_, ()> {
        self.changing
            .lock()
            .unwrap_or_else(|held| held.into_inner())
    }

    fn is_there(&self, at: u64) -> bool {
        // After it the part's entries can be read.
        self.there[(at / PAGE / self.part_pages) as usize].load(Ordering::Acquire) != 0
    }

    /// Whether the entry of the page at `at` can be written now. `false` when the host has no
    /// memory left for it: the page then stays the kernel's.
    #[must_use]
    pub fn ready(&self, at: u64) -> bool {
        if at / PAGE >= self.pages {
            return false;
        }
        if self.is_there(at) {
            return true;
        }
        let _changing = self.changing();
        let part = (at / Self::part()) as usize;
        if self.is_there(at) {
            return true;
        }
        if (self.entries)
            .have(part * Table::part(), Table::part())
            .is_err()
        {
            return false;
        }
        self.there[part].store(1, Ordering::Release);
        true
    }

    /// Gives the host back the parts that speak of the `len` bytes of the kernel's memory from
    /// `at` alone. Their pages are all free and stay so during the call, and the caller keeps
    /// everybody else of this process from looking at an entry meanwhile, as it does when one is
    /// changed ([`Owners::set`]).
    pub fn let_go(&self, at: u64, len: u64) {
        let _changing = self.changing();
        let end = at.saturating_add(len).min(self.pages * PAGE) / Self::part();
        for part in at.div_ceil(Self::part())..end {
            let there = &self.there[part as usize];
            if there.swap(0, Ordering::AcqRel) == 0 {
                continue;
            }
            // SAFETY: nobody touches an entry whose part is not there, and nobody was at one: the
            // kernel does not look at one of a free page, and nobody else does during the call.
            let gone =
                unsafe { (self.entries).let_go(part as usize * Table::part(), Table::part()) };
            // A part the host kept is there still, and says of its pages what it said.
            if gone.is_err() {
                there.store(1, Ordering::Release);
            }
        }
    }

    /// Where the kernel finds the entries: two words for each page, from the first page on.
    pub fn address(&self) -> u64 {
        self.entries.address() as u64
    }

    /// One word of the entry of the page at `at`, whose part is there.
    fn word(&self, at: u64, word: usize) -> &AtomicU64 {
        assert!(at / PAGE < self.pages && word < ENTRY);
        let entry = (at / PAGE) as usize * ENTRY + word;
        // SAFETY: the entry is inside the table, whose part of it is there as long as its page is
        // in use; the table begins at a page, so a word is at a multiple of its size. Everybody
        // reads and writes it as a whole.
        unsafe { &*self.entries.address().cast::<AtomicU64>().add(entry) }
    }

    /// Where the bytes of the page at `at` are.
    pub fn of(&self, at: u64) -> Owner {
        if !self.is_there(at) {
            return Owner::Kernel;
        }
        match self.word(at, 0).load(Ordering::Acquire) {
            0 => Owner::Kernel,
            NEW => Owner::New,
            space => Owner::Space {
                space,
                guest: self.word(at, 1).load(Ordering::Relaxed),
            },
        }
    }

    /// Says where the bytes of the page at `at` are from now on. For any but the kernel's
    /// memory, [`Owners::ready`] said before that the entry can be written.
    pub fn set(&self, at: u64, owner: Owner) {
        if !self.is_there(at) {
            assert!(owner == Owner::Kernel, "the page's entry is not there");
            return;
        }
        let space = match owner {
            Owner::Kernel => 0,
            Owner::New => NEW,
            Owner::Space { space, guest } => {
                assert!(space != 0 && space != NEW);
                self.word(at, 1).store(guest, Ordering::Relaxed);
                space
            }
        };
        self.word(at, 0).store(space, Ordering::Release);
    }

    /// The pages that are in the memory of the process of `space`.
    pub fn held_by(&self, space: u64) -> Vec<u64> {
        let _changing = self.changing();
        let part = Self::part_pages();
        (0..self.there.len() as u64)
            .filter(|&at| self.is_there(at * Self::part()))
            .flat_map(|at| at * part..((at + 1) * part).min(self.pages))
            .map(|page| page * PAGE)
            .filter(|&at| self.word(at, 0).load(Ordering::Acquire) == space)
            .collect()
    }
}
