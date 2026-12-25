//! Which of the kernel's pages live in the memory of a guest process, and where.
//!
//! The kernel hands a process pages of its own physical memory, which every process of the
//! guest shares. The host may put a page that one process alone uses into that process's own
//! memory instead. The kernel still counts it as the page it handed out, and has to know one
//! thing of it: before it touches what is in the page itself, or lets another process have it,
//! the page has to be brought back.
//!
//! So there is an entry for each page, which the kernel reads without a call. It writes there that
//! a page is new and is to read as zeros, instead of writing the zeros. Only then can the page go
//! to a process without ever taking memory here.
//!
//! A process can end without the kernel having asked for that, and takes the bytes of its pages
//! with it. An entry says so of a page that somebody wants then ([`Owner::Lost`]), until the kernel
//! has filled the page again, as it can with a page of a file, and written that into the entry.
//!
//! The table has an entry for every page the kernel could have, and holds memory only for the
//! parts with a page of a process in them. A byte beside it says of each part whether it is
//! there, and nobody touches an entry of one that is not: its pages are the kernel's. A part
//! comes ([`Owners::ready`]) before the first such page is noted in it, and goes when the kernel
//! gives the host back the free memory it speaks of: first it is there no more for who looks
//! ([`Owners::leave`]), and its memory goes ([`Owners::let_go`]) once the kernel says that nobody
//! who saw it there before is still at an entry of it.

use dsx_memory::table::Table;
use dsx_memory::PAGE;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard};

/// The entry of a page the kernel handed out as zeros and wrote nothing to, in the kernel's
/// `asm/host.h` as `HOSTED_PAGE_NEW`.
const NEW: u64 = u64::MAX;
/// The entry of a page whose bytes went with the process that had them, as `HOSTED_PAGE_LOST`.
const LOST: u64 = u64::MAX - 1;
// An entry is the number of the space, 0 for none, and the address the process has the page at.
const ENTRY: usize = 2;
const ENTRY_BYTES: usize = ENTRY * size_of::<u64>();

/// What the byte of a part says. The kernel touches the entries of a part only when it is `THERE`.
const GONE: u8 = 0;
const THERE: u8 = 1;
/// Its memory is there still, for who looked before: nobody else may touch it.
const LEAVING: u8 = 2;
/// Its memory is not there, and a driver of the host's may hold any page it speaks of
/// ([`Owners::hold_part`]), in the kernel's `asm/host.h` as `HOSTED_OWNERS_HELD`.
const HELD_PART: u8 = 3;
// In the second word, whose address is of a whole page: a driver of the host's may hold the page of
// the kernel's memory ([`Owners::hold`]), in the kernel's `asm/host.h` as `HOSTED_PAGE_HELD`; and
// the process may have the page in the kernel's memory although it is its own
// ([`Owners::double`]).
const HELD: u64 = 1;
const DOUBLE: u64 = 2;
// Two that a page keeps as it goes from one use to the next, since they speak of the kernel's memory
// at its place and of nobody's page: it holds nothing ([`Owners::empty`]), as `HOSTED_PAGE_EMPTY`; and
// it held nothing when the kernel took it for something ([`Owners::unwritten`]), as
// `HOSTED_PAGE_UNWRITTEN`. The kernel turns the first into the second as it takes a page it may write.
const EMPTY: u64 = 4;
const UNWRITTEN: u64 = 8;
const MARKS: u64 = HELD | DOUBLE | EMPTY | UNWRITTEN;

/// Where the bytes of one page are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// In the kernel's memory.
    Kernel,
    /// Nowhere yet: they are zeros.
    New,
    /// In the memory of the process of `space`, which has or had the page at `guest`.
    Space { space: u64, guest: u64 },
    /// Nowhere any more: they were in the memory of a process that is gone.
    Lost,
}

/// The entries of all pages of a kernel's memory.
pub struct Owners {
    entries: Table,
    pages: u64,
    /// [`THERE`] for each part that is. The kernel reads it.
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
                .map(|_| AtomicU8::new(GONE))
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

    /// Where the kernel finds which parts are there: a byte for each, 1 for one that is.
    pub fn there(&self) -> u64 {
        self.there.as_ptr() as u64
    }

    /// How many bytes of the table are there.
    pub fn held_bytes(&self) -> u64 {
        let there = (self.there.iter())
            .filter(|part| matches!(part.load(Ordering::Relaxed), THERE | LEAVING));
        (there.count() * Table::part()) as u64
    }

    fn changing(&self) -> MutexGuard<'_, ()> {
        self.changing
            .lock()
            .unwrap_or_else(|held| held.into_inner())
    }

    fn is_there(&self, at: u64) -> bool {
        // After it the part's entries can be read.
        self.there[(at / PAGE / self.part_pages) as usize].load(Ordering::Acquire) == THERE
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
        // Each page has a mark of its own from here on.
        if self.there[part].load(Ordering::Relaxed) == HELD_PART {
            let first = part as u64 * self.part_pages;
            for page in first..(first + self.part_pages).min(self.pages) {
                self.word(page * PAGE, 1).fetch_or(HELD, Ordering::Relaxed);
            }
        }
        self.there[part].store(THERE, Ordering::Release);
        true
    }

    /// The parts that speak of the `len` bytes of the kernel's memory from `at` alone.
    fn parts_of(&self, at: u64, len: u64) -> std::ops::Range<usize> {
        let end = at.saturating_add(len).min(self.pages * PAGE) / Self::part();
        at.div_ceil(Self::part()) as usize..end as usize
    }

    /// Has the parts that speak of the `len` bytes of the kernel's memory from `at` alone be there
    /// no more for who looks from now on, and says how many were. Their pages are all free, and
    /// stay so until [`Owners::let_go`].
    pub fn leave(&self, at: u64, len: u64) -> u64 {
        let _changing = self.changing();
        let leaves = |part: &usize| {
            self.there[*part]
                .compare_exchange(THERE, LEAVING, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        };
        self.parts_of(at, len).filter(leaves).count() as u64
    }

    /// Gives the host back the memory of the parts that [`Owners::leave`] was told of for these
    /// bytes. The caller answers for it that nobody is at an entry of theirs any more: the kernel
    /// waited for who saw them there, and nobody else of this process looks at an entry during the
    /// call, as when one is changed ([`Owners::set`]).
    pub fn let_go(&self, at: u64, len: u64) {
        let _changing = self.changing();
        for part in self.parts_of(at, len) {
            let there = &self.there[part];
            if there.load(Ordering::Acquire) != LEAVING {
                continue;
            }
            there.store(GONE, Ordering::Release);
            // SAFETY: nobody touches an entry whose part is not there, and nobody is at one still,
            // as the caller says.
            let gone = unsafe { (self.entries).let_go(part * Table::part(), Table::part()) };
            // A part the host kept is there still, and says of its pages what it said.
            if gone.is_err() {
                there.store(THERE, Ordering::Release);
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
            LOST => Owner::Lost,
            space => Owner::Space {
                space,
                guest: self.word(at, 1).load(Ordering::Relaxed) & !MARKS,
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
            Owner::Lost => LOST,
            Owner::Space { space, guest } => {
                assert!(space != 0 && space < LOST);
                let marks = self.word(at, 1).load(Ordering::Relaxed) & MARKS;
                self.word(at, 1).store(guest | marks, Ordering::Relaxed);
                space
            }
        };
        self.word(at, 0).store(space, Ordering::Release);
    }

    /// Says that a driver of the host's may hold the page at `at` of the kernel's memory, whatever
    /// the kernel does with it: a process had it that has the driver take memory of its own by
    /// its address. The page keeps the mark until [`Owners::release`], and
    /// its part of the table is there that long: the page is not free.
    pub fn hold(&self, at: u64) {
        assert!(at / PAGE < self.pages);
        while !self.ready(at) {
            if self.hold_part(at) {
                return;
            }
        }
        self.word(at, 1).fetch_or(HELD, Ordering::Release);
    }

    /// What [`Owners::hold`] says where the host has no memory for the page's part of the table:
    /// the driver may hold any page the part speaks of. It takes no memory. Each of them that is
    /// free leaves the kernel's memory then, which costs a page that nobody holds no more than its
    /// next use costs. `false` when the part is there after all.
    pub fn hold_part(&self, at: u64) -> bool {
        let _changing = self.changing();
        let gone = !self.is_there(at);
        if gone {
            self.there[(at / Self::part()) as usize].store(HELD_PART, Ordering::Release);
        }
        gone
    }

    /// Says that a process has its own page at `at` in the kernel's memory, as it does with one it
    /// has at two addresses. [`Owners::ready`] said before that the entry can be written.
    pub fn double(&self, at: u64) {
        self.word(at, 1).fetch_or(DOUBLE, Ordering::Relaxed);
        self.written(at);
    }

    /// Whether [`Owners::double`] was said of the page at `at`.
    pub fn is_double(&self, at: u64) -> bool {
        self.is_there(at) && self.word(at, 1).load(Ordering::Relaxed) & DOUBLE != 0
    }

    /// The page at `at` is nobody's now. Whether [`Owners::hold`] was said of it: then what the
    /// driver may still hold has to leave the kernel's memory before the page is used again.
    pub fn release(&self, at: u64) -> bool {
        // An entry that is not there has no mark of its own.
        match self.there[(at / Self::part()) as usize].load(Ordering::Acquire) {
            THERE => {}
            part => return part == HELD_PART,
        }
        let word = self.word(at, 1);
        // Most pages have no mark, and their entries are not written.
        word.load(Ordering::Acquire) & (HELD | DOUBLE) != 0
            && word.fetch_and(!(HELD | DOUBLE), Ordering::AcqRel) & HELD != 0
    }

    /// Has `let_go` give the host back what the kernel's memory holds of the `pages` pages from
    /// `at`, whose bytes are elsewhere from now on. It is called for each run of those that may hold
    /// something, by where the run begins and how many pages it has, and says whether the host took
    /// it. Until a page is written there ([`Owners::written`], or by the kernel, which says so
    /// itself) it holds nothing, and is not let go of again. The entries are there.
    pub fn empty(&self, at: u64, pages: u64, mut let_go: impl FnMut(u64, u64) -> bool) {
        let holds =
            |page: &u64| self.word(at + page * PAGE, 1).load(Ordering::Relaxed) & EMPTY == 0;
        let mut page = 0;
        while let Some(first) = (page..pages).find(holds) {
            page = (first..pages).find(|page| !holds(page)).unwrap_or(pages);
            if !let_go(at + first * PAGE, page - first) {
                continue;
            }
            for page in first..page {
                let word = self.word(at + page * PAGE, 1);
                word.fetch_or(EMPTY, Ordering::Relaxed);
                word.fetch_and(!UNWRITTEN, Ordering::Relaxed);
            }
        }
    }

    /// The kernel took the page at `at` for something and has not written there. Where it held nothing
    /// until then, it holds nothing now, and is not let go of ([`Owners::empty`]).
    ///
    /// A host that counts a page as held from when it is made ready (macOS) is told of each.
    pub fn unwritten(&self, at: u64) {
        let word = self.word(at, 1);
        if cfg!(not(target_os = "macos")) && word.load(Ordering::Relaxed) & UNWRITTEN != 0 {
            word.fetch_or(EMPTY, Ordering::Relaxed);
            word.fetch_and(!UNWRITTEN, Ordering::Relaxed);
        }
    }

    /// Something is written to the page at `at` of the kernel's memory.
    pub fn written(&self, at: u64) {
        if self.is_there(at) {
            let word = self.word(at, 1);
            if word.load(Ordering::Relaxed) & (EMPTY | UNWRITTEN) != 0 {
                word.fetch_and(!(EMPTY | UNWRITTEN), Ordering::Relaxed);
            }
        }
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

    /// Writes to `pages` where the first pages from byte `from` on are, in order, whose bytes are
    /// in the memory of a process, whichever, and returns how many: with fewer than there is room
    /// for, there are no more.
    pub fn away_from(&self, from: u64, pages: &mut [u64]) -> usize {
        let mut count = 0;
        self.look_through(from.div_ceil(PAGE)..self.pages, |at| {
            if let Some(next) = pages.get_mut(count) {
                *next = at;
                count += 1;
            }
            count < pages.len()
        });
        count
    }

    /// Has `each` look at the pages of `pages` whose bytes are in the memory of a process, in
    /// order, until it says that it has seen enough. A part cannot go while its entries are read,
    /// and one can come or go before the next is: whoever waits for that waits for one part.
    fn look_through(&self, pages: std::ops::Range<u64>, mut each: impl FnMut(u64) -> bool) {
        let mut page = pages.start;
        while page < pages.end {
            let end = ((page / self.part_pages + 1) * self.part_pages).min(pages.end);
            if self.is_there(page * PAGE) {
                let _changing = self.changing();
                for at in (page..end).map(|page| page * PAGE) {
                    if matches!(self.of(at), Owner::Space { .. }) && !each(at) {
                        return;
                    }
                }
            }
            page = end;
        }
    }
}
