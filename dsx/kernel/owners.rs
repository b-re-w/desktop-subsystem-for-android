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
use dsx_memory::{Pool, PAGE};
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

/// Writes `space`, and `guest` with what `stays` leaves of the second word, into the entry at `entry`
/// in one, if it is of a new page still. A mark that somebody sets meanwhile is not lost.
///
/// # Safety
///
/// `entry` is two words that can be written, at a multiple of 16, and the processor has
/// `cmpxchg16b`.
#[cfg(target_arch = "x86_64")]
unsafe fn exchange_new(entry: *mut u64, space: u64, guest: u64, stays: u64) -> bool {
    // SAFETY: the caller's contract.
    let mut said = unsafe { AtomicU64::from_ptr(entry.add(1)) }.load(Ordering::Relaxed);
    loop {
        let (had, had_guest): (u64, u64);
        // SAFETY: the caller's contract. The compiler keeps `rbx` for itself, so it has its value
        // again at the end.
        unsafe {
            std::arch::asm!(
                "xchg {low}, rbx",
                "lock cmpxchg16b xmmword ptr [rdi]",
                "mov rbx, {low}",
                low = inout(reg) space => _,
                in("rdi") entry,
                in("rcx") guest | said & stays,
                inout("rax") NEW => had,
                inout("rdx") said => had_guest,
                options(nostack),
            );
        }
        if had != NEW {
            return false;
        }
        if had_guest == said {
            return true;
        }
        // A mark of the page changed meanwhile.
        said = had_guest;
    }
}

/// As the other, whose instruction every processor of this kind has.
///
/// # Safety
///
/// `entry` is two words that can be written, at a multiple of 16.
#[cfg(target_arch = "aarch64")]
unsafe fn exchange_new(entry: *mut u64, space: u64, guest: u64, stays: u64) -> bool {
    let had: u64;
    // SAFETY: the caller's contract. The write is done only if nobody wrote either word since the
    // read.
    unsafe {
        std::arch::asm!(
            "2:",
            "ldaxp {had}, {said}, [{entry}]",
            "cmp {had}, {new}",
            "b.ne 3f",
            "and {said}, {said}, {stays}",
            "orr {said}, {said}, {guest}",
            "stlxp {failed:w}, {space}, {said}, [{entry}]",
            "cbnz {failed:w}, 2b",
            "b 4f",
            "3:",
            "clrex",
            "4:",
            entry = in(reg) entry,
            new = in(reg) NEW,
            stays = in(reg) stays,
            guest = in(reg) guest,
            space = in(reg) space,
            had = out(reg) had,
            said = out(reg) _,
            failed = out(reg) _,
            options(nostack),
        );
    }
    had == NEW
}

/// The entries of all pages of a kernel's memory.
pub struct Owners {
    /// A byte for each part of the entries, [`THERE`] for each that is, and behind those bytes, from
    /// a part of the table's own on, the entries. The kernel reads both, and where its code runs in a
    /// program's compartment ([`Owners::beside`]), it does so there.
    table: Table,
    /// Where the entries begin in the table.
    entries: usize,
    pages: u64,
    /// How many pages one part speaks of.
    part_pages: u64,
    /// Held while a part comes or goes, and while all of them are looked through.
    changing: Mutex<()>,
}

impl Owners {
    /// Entries for `len` bytes of memory: each page is in the kernel's.
    pub fn new(len: u64) -> Self {
        Self::over(Table::new(Self::table_len(len) as usize), len)
    }

    /// As [`Owners::new`] for all of `memory`, in the room behind it where it was made with some, so
    /// that a process that is given the kernel's memory there can be given the entries as well.
    pub fn beside(memory: &Pool) -> Self {
        let len = memory.len();
        Self::over(Table::beside(memory, Self::table_len(len) as usize), len)
    }

    /// How many bytes of addresses the table for `len` bytes of memory has.
    pub fn table_len(len: u64) -> u64 {
        let pages = len.div_ceil(PAGE);
        Self::marks_len(pages) as u64 + pages * ENTRY_BYTES as u64
    }

    /// How many bytes the marks of the parts have, whole parts of the table.
    fn marks_len(pages: u64) -> usize {
        (pages.div_ceil(Self::part_pages()) as usize)
            .max(1)
            .next_multiple_of(Table::part())
    }

    fn over(table: std::io::Result<Table>, len: u64) -> Self {
        let pages = len.div_ceil(PAGE);
        let entries = Self::marks_len(pages);
        // Addresses, and a few pages for the marks: a host that has none left for them could not
        // hold the memory the table speaks of either. Marks that read as zeros say GONE.
        let table = table
            .and_then(|table| table.have(0, entries).map(|()| table))
            .expect("the host has no room for the table of the kernel's pages");
        Self {
            table,
            entries,
            pages,
            part_pages: Self::part_pages(),
            changing: Mutex::new(()),
        }
    }

    fn marks(&self) -> &[AtomicU8] {
        let parts = self.pages.div_ceil(self.part_pages) as usize;
        // SAFETY: the first bytes of the table, which are there as long as the table is, and which
        // everybody reads and writes as atomic bytes.
        unsafe { std::slice::from_raw_parts(self.table.address().cast(), parts) }
    }

    /// What the entries take: how many parts are there, how many blocks of 16 MiB of the kernel's
    /// memory have one, and how many bytes the host set aside for entries that are not there any more.
    pub fn taken(&self) -> [u64; 3] {
        const BLOCK: u64 = 16 << 20;
        let there = |part: &u64| {
            let mark = self.marks()[*part as usize].load(Ordering::Relaxed);
            matches!(mark, THERE | LEAVING)
        };
        let mut blocks: Vec<u64> = (0..self.marks().len() as u64).filter(there).collect();
        let parts = blocks.len() as u64;
        blocks
            .iter_mut()
            .for_each(|part| *part = *part * Self::part() / BLOCK);
        blocks.dedup();
        let held = parts * Table::part() as u64 + self.entries as u64;
        [parts, blocks.len() as u64, self.table.promised(held)]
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
        self.marks().as_ptr() as u64
    }

    /// How many bytes of the table are there.
    pub fn held_bytes(&self) -> u64 {
        let there = (self.marks().iter())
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
        self.marks()[(at / PAGE / self.part_pages) as usize].load(Ordering::Acquire) == THERE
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
        if (self.table)
            .have(self.entries + part * Table::part(), Table::part())
            .is_err()
        {
            return false;
        }
        // Each page has a mark of its own from here on.
        if self.marks()[part].load(Ordering::Relaxed) == HELD_PART {
            let first = part as u64 * self.part_pages;
            for page in first..(first + self.part_pages).min(self.pages) {
                self.word(page * PAGE, 1).fetch_or(HELD, Ordering::Relaxed);
            }
        }
        self.marks()[part].store(THERE, Ordering::Release);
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
            self.marks()[*part]
                .compare_exchange(THERE, LEAVING, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        };
        self.parts_of(at, len).filter(leaves).count() as u64
    }

    /// Gives the host back the memory of the parts that [`Owners::leave`] was told of for these
    /// bytes. The caller answers for it that nobody is at an entry of theirs any more: the kernel
    /// waited for who saw them there, and nobody else of this process looks at an entry during the
    /// call, as when one is changed ([`Owners::set`]).
    ///
    /// Returns the pieces of the table that a process which was given them is to let go of, as
    /// [`Table::let_go`] does.
    #[must_use]
    pub fn let_go(&self, at: u64, len: u64) -> Vec<(u64, u64)> {
        let _changing = self.changing();
        let mut pieces = Vec::new();
        for part in self.parts_of(at, len) {
            let there = &self.marks()[part];
            if there.load(Ordering::Acquire) != LEAVING {
                continue;
            }
            there.store(GONE, Ordering::Release);
            // SAFETY: nobody touches an entry whose part is not there, and nobody is at one still,
            // as the caller says.
            let gone =
                unsafe { (self.table).let_go(self.entries + part * Table::part(), Table::part()) };
            match gone {
                Ok(gone) => pieces.extend(gone),
                // A part the host kept is there still. Its pages are free, whatever it says of them.
                Err(_) => there.store(THERE, Ordering::Release),
            }
        }
        pieces
    }

    /// Every process that was given `gone`, as [`Owners::let_go`] returned it, let go of it.
    pub fn free_pieces(&self, gone: &[(u64, u64)]) {
        // A piece the host kept has no page with anything in it, and serves again as it is.
        let _ = self.table.release(gone);
    }

    /// Where the kernel finds the entries: two words for each page, from the first page on.
    pub fn address(&self) -> u64 {
        // SAFETY: the entries begin inside the table.
        unsafe { self.table.address().add(self.entries) as u64 }
    }

    /// One word of the entry of the page at `at`, whose part is there.
    fn word(&self, at: u64, word: usize) -> &AtomicU64 {
        assert!(at / PAGE < self.pages && word < ENTRY);
        let entry = (at / PAGE) as usize * ENTRY + word;
        // SAFETY: the entry is inside the table, whose part of it is there as long as its page is
        // in use; the entries begin at a page, so a word is at a multiple of its size. Everybody
        // reads and writes it as a whole.
        unsafe { &*(self.address() as *const AtomicU64).add(entry) }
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

    /// As [`Owners::set`] for a page that is [`Owner::New`] and that the caller has claimed. `false`,
    /// and nothing said, when it is not new: the kernel's code in the compartment of the page's
    /// process, which claims nothing, gave it to that process meanwhile (`hosted_page_goes()`). Both
    /// change the entry's two words at once, so one of them is first and the other sees it.
    pub fn from_new(&self, at: u64, owner: Owner) -> bool {
        if !self.is_there(at) || self.word(at, 0).load(Ordering::Acquire) != NEW {
            return false;
        }
        // The new address, and what stays of the second word.
        let (space, guest, stays) = match owner {
            Owner::New => return true,
            Owner::Kernel => (0, 0, u64::MAX),
            Owner::Lost => (LOST, 0, u64::MAX),
            Owner::Space { space, guest } => {
                assert!(space != 0 && space < LOST);
                (space, guest, MARKS)
            }
        };
        #[cfg(target_arch = "x86_64")]
        if !std::arch::is_x86_feature_detected!("cmpxchg16b") {
            self.set(at, owner);
            return true;
        }
        // SAFETY: the entry is there, and begins at a multiple of its 16 bytes: the entries begin at
        // a page. The processor has the instruction. Everybody else changes the words as atomics.
        unsafe { exchange_new(self.word(at, 0).as_ptr(), space, guest, stays) }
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
            self.marks()[(at / Self::part()) as usize].store(HELD_PART, Ordering::Release);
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

    /// Whether nothing is in the kernel's memory of the pages from `at` whose bits in `pages` are
    /// set, the first in the lowest: each is in a process's, or is zeros that nobody has written, and
    /// neither a driver of the host's nor a process at two addresses has the kernel's page. What the
    /// marks say of the page's place there ([`Owners::empty`], [`Owners::unwritten`]) is no reason to
    /// keep it.
    pub fn are_away(&self, at: u64, pages: u64) -> bool {
        (0..u64::from(u64::BITS))
            .filter(|page| pages & 1 << page != 0)
            .map(|page| at + page * PAGE)
            .all(|at| {
                matches!(self.of(at), Owner::New | Owner::Space { .. })
                    && self.word(at, 1).load(Ordering::Acquire) & (HELD | DOUBLE) == 0
            })
    }

    /// The page at `at` is nobody's now. Whether [`Owners::hold`] was said of it: then what the
    /// driver may still hold has to leave the kernel's memory before the page is used again.
    pub fn release(&self, at: u64) -> bool {
        // An entry that is not there has no mark of its own.
        match self.marks()[(at / Self::part()) as usize].load(Ordering::Acquire) {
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
        (0..self.marks().len() as u64)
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
