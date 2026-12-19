//! An address space on Linux: the guest's code runs in the host process itself, at the guest's
//! addresses, so a change is a change of the process's own memory map.
//!
//! The guest's kernel sets aside the only addresses the host may use in the process (`[host]`):
//! everything else is the guest's, and this maps there only what the kernel says. What the
//! address space needs of its own is in a [`Room`] among the host's addresses: a scratch area,
//! and the shelf, which has a place for each page of the pool (`crate::own`).
//!
//! - A page of the pool is mapped from the pool's file at the guest address, shared: there is one
//!   page in host memory however many processes map it.
//! - A page of a file is mapped from the file's descriptor: it is the host's cache of the file.
//! - A page of the process's own is its private memory, right at the guest address. The first
//!   time it is fresh zeros from the host. When the kernel takes it away but keeps it (to learn
//!   whether it is used, before it drops it), it stays where it is with no access (parked), and
//!   the guest's code faults on it as on nothing. When the kernel maps it again there, it is
//!   only allowed again; when at another address, it moves there with `mremap`, which copies
//!   nothing.
//! - When the kernel maps something else over a parked page, or over a page of the process's own
//!   that it moves away, the page moves onto its place on the shelf, with its bytes and without
//!   a copy, and stays there until the kernel maps it again, brings it or drops it. The shelf is
//!   among the host's own addresses, so nothing is ever mapped outside them for this. The
//!   kernel's process finds the page there too: a place is the page's number in the pool, and an
//!   empty place cannot be read, so it is told from a page that is at its guest address.
//! - Linux has no way to show one page of private memory at two addresses. When the kernel maps a
//!   page of the process's own at a second address while it is at the first, the page moves into
//!   the pool, at its own place there (one copy), and both addresses, and its place on the shelf,
//!   map it from the pool. The process alone still uses it; the kernel still counts it as the
//!   process's, and when it drops the page, the pool's page is free memory of the kernel's, which
//!   it gives back to the host as it does any.
//! - Bringing a page into the pool writes its bytes there with `pwrite` and maps the pool's page
//!   in its place. Taking a page home reads the pool's bytes into fresh private memory in the
//!   scratch area with `pread`, and moves that over the guest address with `mremap`, which
//!   replaces the pool's page in one step: no thread ever sees zeros there. While the bytes are
//!   copied, the page is read-only: a thread that writes it meanwhile waits for the kernel, as
//!   one that touches a page in the middle of a change does on every host.
//!
//! The host's own page tables are the truth for every thread of the process, so no thread has
//! anything to forget, and applying changes needs nothing more once the calls return.

use super::{Change, Run, Runs, Source};
use crate::file::{map_at, protection};
use crate::own::{map_fixed, move_pages, protect, unmap, Own};
use crate::{Access, PoolFile, PAGE};
use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;

/// How many pages a page going home moves through the scratch area at once.
const SCRATCH_PAGES: u64 = 16;
const SCRATCH: u64 = SCRATCH_PAGES * PAGE;

/// What an address space of a guest process keeps among the host's own addresses of the process
/// (`[host]`): the scratch area that pages going home are filled in, then the shelf, a place for
/// each page of the pool.
///
/// The kernel's process reads and writes a page of the process's own at its guest address, or at
/// its place on the shelf ([`Room::shelf`]) when it is there: it reads the place first, since a
/// place with no page cannot be read at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    at: u64,
    pool_len: u64,
}

impl Room {
    /// The room from `at`, for a pool of `pool_len` bytes. Both are whole pages.
    pub fn new(at: u64, pool_len: u64) -> Self {
        assert!(at % PAGE == 0 && pool_len % PAGE == 0);
        Self { at, pool_len }
    }

    /// How many bytes the room of a pool of `pool_len` bytes takes. They are addresses only: the
    /// room holds memory for the pages on the shelf alone.
    pub fn len_for(pool_len: u64) -> u64 {
        SCRATCH + pool_len
    }

    /// Where the room begins.
    pub fn at(&self) -> u64 {
        self.at
    }

    /// How many bytes it takes.
    pub fn len(&self) -> u64 {
        Self::len_for(self.pool_len)
    }

    /// Whether it takes no bytes. It never does.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Where the place on the shelf is of the process's own page that the kernel has at byte
    /// `at` of the pool.
    pub fn shelf(&self, at: u64) -> u64 {
        assert!(at < self.pool_len, "the page is not one of the pool's");
        self.at + SCRATCH + at
    }

    fn scratch(&self) -> u64 {
        self.at
    }
}

/// Where a page of the process's own is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// At `guest`, as the kernel mapped it, or with no access there (`parked`) after the kernel
    /// took it away and kept it.
    Guest { guest: u64, parked: bool },
    /// On its place on the shelf.
    Shelf,
    /// In the pool, at its own place there, and shown on its place on the shelf.
    Pool,
}

/// A value that goes on page by page with the run it is of.
trait Along: Copy {
    fn along(self, bytes: u64) -> Self;
}

impl Along for u64 {
    fn along(self, bytes: u64) -> Self {
        self + bytes
    }
}

impl Along for Place {
    fn along(self, bytes: u64) -> Self {
        match self {
            Place::Guest { guest, parked } => Place::Guest {
                guest: guest + bytes,
                parked,
            },
            other => other,
        }
    }
}

/// Runs of pages by where they start: how many, and the value of the first.
struct Ranges<V>(BTreeMap<u64, (u64, V)>);

impl<V: Along> Ranges<V> {
    fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// The parts of runs in `pages` pages from `at`, cut at the ends: where each begins, how
    /// many pages, and the value there.
    fn within(&self, at: u64, pages: u64) -> Vec<(u64, u64, V)> {
        let end = at + pages * PAGE;
        let first = self
            .0
            .range(..=at)
            .next_back()
            .map_or(at, |(&start, _)| start);
        (self.0.range(first..end))
            .filter_map(|(&start, &(count, value))| {
                let (from, to) = (start.max(at), (start + count * PAGE).min(end));
                (from < to).then(|| (from, (to - from) / PAGE, value.along(from - start)))
            })
            .collect()
    }

    /// Every page in `pages` pages from `at`, in parts: those of runs with their value, and those
    /// of none with `None`.
    fn parts(&self, at: u64, pages: u64) -> Vec<(u64, u64, Option<V>)> {
        let end = at + pages * PAGE;
        let mut parts = Vec::new();
        let mut next = at;
        for (from, count, value) in self.within(at, pages) {
            if next < from {
                parts.push((next, (from - next) / PAGE, None));
            }
            parts.push((from, count, Some(value)));
            next = from + count * PAGE;
        }
        if next < end {
            parts.push((next, (end - next) / PAGE, None));
        }
        parts
    }

    /// Takes away what is in `pages` pages from `at`, and returns it as [`Ranges::within`] does.
    fn cut(&mut self, at: u64, pages: u64) -> Vec<(u64, u64, V)> {
        let parts = self.within(at, pages);
        let end = at + pages * PAGE;
        let first = self
            .0
            .range(..=at)
            .next_back()
            .map_or(at, |(&start, _)| start);
        let touched: Vec<(u64, (u64, V))> = (self.0.range(first..end))
            .map(|(&start, &run)| (start, run))
            .collect();
        for (start, (count, value)) in touched {
            let run_end = start + count * PAGE;
            if run_end <= at {
                continue;
            }
            self.0.remove(&start);
            if start < at {
                self.0.insert(start, ((at - start) / PAGE, value));
            }
            if run_end > end {
                self.0
                    .insert(end, ((run_end - end) / PAGE, value.along(end - start)));
            }
        }
        parts
    }

    /// Has `pages` pages from `at` be `value` and on, whatever they were.
    fn put(&mut self, at: u64, pages: u64, value: V) {
        self.cut(at, pages);
        self.0.insert(at, (pages, value));
    }

    /// Takes every run, and leaves none.
    fn take_all(&mut self) -> Vec<(u64, u64, V)> {
        (std::mem::take(&mut self.0).into_iter())
            .map(|(start, (count, value))| (start, count, value))
            .collect()
    }
}

/// What is mapped at a guest process's addresses, and from where.
pub struct AddressSpace {
    pool: Arc<PoolFile>,
    room: Room,
    shelf: Own,
    // By guest address, the ranges that are mapped as the kernel said.
    runs: Runs,
    // By their place in the pool, the process's own pages, wherever they are.
    owned: Ranges<Place>,
    // By guest address, the process's own pages that are kept there with no access, each with its
    // place in the pool.
    parked: Ranges<u64>,
    // The files a change names by a number of the kernel's process
    // ([`AddressSpace::give_file`]): this process's own descriptor of each.
    files: BTreeMap<u32, OwnedFd>,
}

impl AddressSpace {
    /// An empty address space over the pool's file `pool`, which keeps what it needs of its own
    /// in `room`.
    ///
    /// # Safety
    ///
    /// The room's bytes are among the host's own addresses of the process, and the value's from
    /// now on: whatever was mapped there goes. Every address of the process outside the host's
    /// own is the guest's, where nothing of this process's own is: the kernel's changes replace
    /// whatever is there.
    pub unsafe fn new(pool: Arc<PoolFile>, room: Room) -> Result<Self> {
        if room.pool_len != pool.len() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "the room is for a pool of another length",
            ));
        }
        // SAFETY: the caller's contract. The scratch area takes no memory until it is filled.
        unsafe {
            map_fixed(
                room.scratch(),
                SCRATCH,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )?
        };
        Ok(Self {
            // SAFETY: the caller's contract; the shelf is the rest of the room.
            shelf: unsafe { Own::shelf(room.scratch() + SCRATCH, pool.len())? },
            pool,
            room,
            runs: Runs::default(),
            owned: Ranges::new(),
            parked: Ranges::new(),
            files: BTreeMap::new(),
        })
    }

    /// Has a change that names the file `number` ([`Change::MapFile`]) map it from `file`, this
    /// process's own descriptor of it, from now on: the number is the kernel's process's, which
    /// has no way to name a descriptor of this process's. A number never given is a descriptor of
    /// this process's itself.
    pub fn give_file(&mut self, number: u32, file: OwnedFd) {
        self.files.insert(number, file);
    }

    /// Lets go of what [`AddressSpace::give_file`] gave as `number`. The pages already mapped
    /// from it stay: the host keeps the file open for them.
    pub fn take_file(&mut self, number: u32) {
        self.files.remove(&number);
    }

    /// The room the address space keeps what it needs of its own in.
    pub fn room(&self) -> Room {
        self.room
    }

    /// Where in this process the 4 bytes at `guest` are, when a page the process may write is
    /// mapped there and they are aligned: at `guest` itself.
    pub fn word(&self, guest: u64) -> Option<*mut u32> {
        if guest % 4 != 0 {
            return None;
        }
        let (_, run) = self.runs.holding(guest)?;
        run.access.write.then_some(guest as *mut u32)
    }

    /// Where the page at `guest` is in what it comes from (the pool, or a file), and the access,
    /// if a page is there.
    pub fn lookup(&self, guest: u64) -> Option<(u64, Access)> {
        self.runs.lookup(guest)
    }

    /// How many pages are mapped as the kernel said.
    pub fn pages(&self) -> u64 {
        self.runs.pages()
    }

    /// Applies the kernel's changes, in order, to this process's memory map.
    ///
    /// A mapping over pages that are mapped replaces them. Pages the mapping finds already
    /// there, with the same access, stay as they are. When this returns, every thread of the
    /// process sees the changes: the host's page tables are the process's.
    ///
    /// # Panics
    ///
    /// When a change is not in whole pages or names pages outside the pool. The kernel's
    /// process sends neither, so the queue it came from is broken and the process cannot go
    /// on.
    pub fn apply(&mut self, changes: &[Change]) -> Result<()> {
        for &change in changes {
            change.check(self.pool.len());
            match change {
                Change::Map {
                    guest,
                    pages,
                    at,
                    access,
                } => self.put(guest, run(pages, Source::Pool, at, access))?,
                Change::MapFile {
                    guest,
                    pages,
                    file,
                    at,
                    access,
                } => self.put(guest, run(pages, Source::File(file), at, access))?,
                Change::MapOwn {
                    guest,
                    pages,
                    at,
                    access,
                } => self.put(guest, run(pages, Source::Own, at, access))?,
                Change::Unmap { guest, pages } => self.take(guest, pages)?,
                Change::Bring { pages, at, .. } => self.bring(pages, at)?,
                Change::Home { guest, pages, at } => self.home(guest, pages, at)?,
                Change::Drop { pages, at } => self.drop_own(at, pages)?,
                // Every page of the pool is reached through the pool's file: there are no pieces.
                Change::Give { .. } | Change::Take { .. } => {}
            }
        }
        Ok(())
    }

    /// Lets go of everything: nothing of the guest is mapped any more, and the process's own
    /// pages are gone. The room stays the address space's.
    pub fn clear(&mut self) -> Result<()> {
        for (start, run) in self.runs.take_all() {
            // SAFETY: the guest's addresses, which the kernel lets go of.
            unsafe { unmap(start, run.pages * PAGE)? };
        }
        for (guest, pages, _) in self.parked.take_all() {
            // SAFETY: as above.
            unsafe { unmap(guest, pages * PAGE)? };
        }
        self.owned.take_all();
        self.shelf.clear(0, self.pool.len())
    }

    /// Maps what of `wanted` is not at `guest` yet.
    fn put(&mut self, guest: u64, wanted: Run) -> Result<()> {
        for (start, run) in self.runs.differing(guest, wanted) {
            let len = run.pages * PAGE;
            let prot = protection(run.access);
            let gone = self.runs.forget(start, run.pages);
            self.clear_way(start, run, &gone)?;
            // The same pages with another access: only the access changes.
            let same = gone.len() == 1
                && gone[0].0 == start
                && (gone[0].1.from, gone[0].1.at, gone[0].1.pages) == (run.from, run.at, run.pages);
            match run.from {
                Source::Pool | Source::File(_) if same => {
                    // SAFETY: the guest's addresses, as the kernel said.
                    unsafe { protect(start, len, prot)? }
                }
                Source::Pool => {
                    // SAFETY: as above.
                    unsafe {
                        map_fixed(
                            start,
                            len,
                            prot,
                            libc::MAP_SHARED,
                            self.pool.descriptor(),
                            run.at,
                        )?
                    }
                }
                Source::File(file) => {
                    let file =
                        (self.files.get(&file)).map_or(file, |given| given.as_raw_fd() as u32);
                    // SAFETY: as above.
                    unsafe { map_at(file, run.at, start, len, run.access)? }
                }
                Source::Own => self.place_own(start, run)?,
            }
            self.runs.insert(start, run);
        }
        Ok(())
    }

    /// Moves the process's own pages that are where `run` goes at `start`, and that are not the
    /// ones that go there, onto their places on the shelf. `gone` is what was mapped there.
    fn clear_way(&mut self, start: u64, run: Run, gone: &[(u64, Run)]) -> Result<()> {
        // Whether the page of the pool at `at` is the one that goes at `guest`.
        let stays = |guest: u64, at: u64| run.from == Source::Own && run.at + (guest - start) == at;
        for &(from, was) in gone.iter().filter(|(_, was)| was.from == Source::Own) {
            for (at, pages, place) in self.owned.within(was.at, was.pages) {
                let guest = from + (at - was.at);
                if place
                    != (Place::Guest {
                        guest,
                        parked: false,
                    })
                    || stays(guest, at)
                {
                    continue;
                }
                // SAFETY: the pages are this process's own private memory at the guest's
                // addresses; what goes there next takes the place of the empty mapping left.
                unsafe { self.shelf.put(guest, at, pages * PAGE)? };
                self.owned.put(at, pages, Place::Shelf);
            }
        }
        for (guest, pages, at) in self.parked.within(start, run.pages) {
            if stays(guest, at) {
                continue;
            }
            // SAFETY: as above.
            unsafe { self.shelf.put(guest, at, pages * PAGE)? };
            self.parked.cut(guest, pages);
            self.owned.put(at, pages, Place::Shelf);
        }
        Ok(())
    }

    /// Has the process's own pages of `run` be at `start`, where nothing else of its own is.
    fn place_own(&mut self, start: u64, run: Run) -> Result<()> {
        let prot = protection(run.access);
        for (at, pages, place) in self.owned.parts(run.at, run.pages) {
            let (to, len) = (start + (at - run.at), pages * PAGE);
            match place {
                // SAFETY (every arm): the guest's addresses, as the kernel said, and the
                // process's own private memory, which nothing but its guest code uses.
                None => unsafe {
                    map_fixed(
                        to,
                        len,
                        prot,
                        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                        -1,
                        0,
                    )?
                },
                Some(Place::Guest { guest, parked }) if guest == to => {
                    unsafe { protect(to, len, prot)? };
                    if parked {
                        self.parked.cut(to, pages);
                    }
                }
                Some(Place::Guest {
                    guest,
                    parked: true,
                }) => {
                    // The guest had nothing at the parked page's address: it stays so.
                    unsafe {
                        move_pages(guest, len, to, false)?;
                        protect(to, len, prot)?;
                    }
                    self.parked.cut(guest, pages);
                }
                Some(Place::Guest { guest, .. }) => {
                    // The page is mapped at `guest` and is to be at `to` as well.
                    self.hold_in_pool(at, pages, guest)?;
                    unsafe {
                        map_fixed(to, len, prot, libc::MAP_SHARED, self.pool.descriptor(), at)?
                    };
                    continue;
                }
                Some(Place::Shelf) => unsafe {
                    self.shelf.move_to(at, len, to)?;
                    protect(to, len, prot)?;
                },
                Some(Place::Pool) => {
                    unsafe {
                        map_fixed(to, len, prot, libc::MAP_SHARED, self.pool.descriptor(), at)?
                    };
                    continue;
                }
            }
            self.owned.put(
                at,
                pages,
                Place::Guest {
                    guest: to,
                    parked: false,
                },
            );
        }
        Ok(())
    }

    /// Moves the process's own pages from `at`, which are mapped at `guest`, into the pool at
    /// their place there, mapped from the pool at `guest` as they were and on the shelf.
    fn hold_in_pool(&mut self, at: u64, pages: u64, guest: u64) -> Result<()> {
        let len = pages * PAGE;
        let access = (self.runs.holding(guest)).map_or(Access::READ_WRITE, |(_, run)| run.access);
        // SAFETY: the guest's addresses, where the process's own pages are: read-only while they
        // are copied, so no thread writes what is copied; the pool's page then replaces each.
        unsafe {
            protect(guest, len, libc::PROT_READ)?;
            self.pool.write_from(at, guest as *const u8, len)?;
            map_fixed(
                guest,
                len,
                protection(access),
                libc::MAP_SHARED,
                self.pool.descriptor(),
                at,
            )?;
        }
        self.shelf.show_pool(&self.pool, at, len)?;
        self.owned.put(at, pages, Place::Pool);
        Ok(())
    }

    /// Takes away what is mapped in `pages` pages from `guest`. The process's own pages stay
    /// there, parked.
    fn take(&mut self, guest: u64, pages: u64) -> Result<()> {
        // What the process mapped there at the kernel's word and keeps no account of (a device's
        // memory, `Spaces::map_file`) goes with the range: every part that no run holds and that
        // holds no parked page of the process's own.
        let end = guest + pages * PAGE;
        let mut gaps = Vec::new();
        let mut next = guest;
        for (start, run) in self.runs.attached(guest, pages) {
            if next < start {
                gaps.push((next, start));
            }
            next = start + run.pages * PAGE;
        }
        if next < end {
            gaps.push((next, end));
        }
        for (from, to) in gaps {
            for (start, count, parked) in self.parked.parts(from, (to - from) / PAGE) {
                if parked.is_none() {
                    // SAFETY: the guest's addresses, as the kernel said.
                    unsafe { unmap(start, count * PAGE)? };
                }
            }
        }
        for (start, run) in self.runs.forget(guest, pages) {
            let len = run.pages * PAGE;
            if run.from != Source::Own {
                // SAFETY: the guest's addresses, as the kernel said.
                unsafe { unmap(start, len)? };
                continue;
            }
            for (at, count, place) in self.owned.parts(run.at, run.pages) {
                let here = start + (at - run.at);
                let mapped = Some(Place::Guest {
                    guest: here,
                    parked: false,
                });
                if place == mapped {
                    // SAFETY: as above. The page stays, and the guest's code faults on it as on
                    // nothing.
                    unsafe { protect(here, count * PAGE, libc::PROT_NONE)? };
                    self.owned.put(
                        at,
                        count,
                        Place::Guest {
                            guest: here,
                            parked: true,
                        },
                    );
                    self.parked.put(here, count, at);
                } else {
                    // A page of the pool (one the process holds there, or one brought) has its
                    // bytes in the pool.
                    // SAFETY: as above.
                    unsafe { unmap(here, count * PAGE)? };
                }
            }
        }
        Ok(())
    }

    /// The process's own pages from `at` are free: they go, with what is in them.
    fn drop_own(&mut self, at: u64, pages: u64) -> Result<()> {
        for (at, count, place) in self.owned.cut(at, pages) {
            let len = count * PAGE;
            match place {
                Place::Guest { guest, parked } => {
                    if !parked {
                        self.runs.forget(guest, count);
                    }
                    self.parked.cut(guest, count);
                    // SAFETY: the guest's addresses, where nothing is any more for the guest.
                    unsafe { unmap(guest, len)? };
                }
                // The pool's page is the kernel's again, which gives it back with its free memory.
                Place::Shelf | Place::Pool => self.shelf.clear(at, len)?,
            }
        }
        Ok(())
    }

    /// Moves the process's own pages from `at` into the pool, with what is in them. Those that
    /// are mapped stay so, from the pool.
    fn bring(&mut self, pages: u64, at: u64) -> Result<()> {
        for (at, count, place) in self.owned.parts(at, pages) {
            let len = count * PAGE;
            match place {
                // A page the process was told of and never had is zeros, with no memory behind.
                None => self.pool.zero(at, len)?,
                Some(Place::Guest { guest, parked }) => {
                    // SAFETY: the guest's addresses, where the process's own pages are:
                    // read-only while they are copied, so no thread writes what is copied.
                    unsafe {
                        protect(guest, len, libc::PROT_READ)?;
                        self.pool.write_from(at, guest as *const u8, len)?;
                    }
                    if parked {
                        // SAFETY: as above; the guest had nothing there.
                        unsafe { unmap(guest, len)? };
                        self.parked.cut(guest, count);
                        continue;
                    }
                    for (start, run) in self.runs.forget(guest, count) {
                        let prot = protection(run.access);
                        let pool = self.pool.descriptor();
                        // SAFETY: as above; the pool's pages replace them in one step.
                        unsafe {
                            map_fixed(
                                start,
                                run.pages * PAGE,
                                prot,
                                libc::MAP_SHARED,
                                pool,
                                run.at,
                            )?
                        };
                        let from = Source::Pool;
                        self.runs.insert(start, Run { from, ..run });
                    }
                }
                Some(Place::Shelf) => {
                    let place = self.shelf.address(at);
                    // SAFETY: the page is on its place, which may be read.
                    unsafe { self.pool.write_from(at, place, len)? };
                    self.shelf.clear(at, len)?;
                }
                // Its bytes are in the pool already.
                Some(Place::Pool) => self.shelf.clear(at, len)?,
            }
        }
        self.owned.cut(at, pages);
        Ok(())
    }

    /// Moves the pool's pages from `at` into the process's own memory, with what is in them.
    /// Those that are mapped from the pool at `guest` are the process's own there after; the
    /// others go onto their places on the shelf.
    fn home(&mut self, guest: u64, pages: u64, at: u64) -> Result<()> {
        // Pages the process has of its own there already have the pool's bytes after.
        self.drop_own(at, pages)?;
        let mapped: Vec<(u64, Run)> = (self.runs.attached(guest, pages).into_iter())
            .filter(|(start, run)| run.from == Source::Pool && run.at == at + (start - guest))
            .collect();
        for &(start, run) in &mapped {
            // SAFETY: the guest's addresses, as the kernel said: read-only while the bytes are
            // copied, so no thread writes what is copied.
            unsafe { protect(start, run.pages * PAGE, libc::PROT_READ)? };
        }
        // Where each page goes: its guest address and access, or its place on the shelf.
        let target = |page: u64| {
            let guest = guest + (page - at);
            (mapped.iter())
                .find(|(start, run)| (*start..*start + run.pages * PAGE).contains(&guest))
                .map(|(_, run)| (guest, run.access))
        };
        let scratch = self.room.scratch();
        let mut chunk = at;
        while chunk < at + pages * PAGE {
            let len = SCRATCH.min(at + pages * PAGE - chunk);
            // SAFETY: the scratch area is the address space's; fresh private memory replaces it.
            unsafe {
                map_fixed(
                    scratch,
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )?;
                self.pool.read_to(chunk, scratch as *mut u8, len)?;
            }
            let mut page = chunk;
            while page < chunk + len {
                // Pages that go side by side to the same kind of place, with the same access.
                let first = target(page);
                let mut end = page + PAGE;
                while end < chunk + len {
                    let next = target(end);
                    let together = match (first, next) {
                        (Some((from, access)), Some((to, more))) => {
                            to == from + (end - page) && access == more
                        }
                        (None, None) => true,
                        _ => false,
                    };
                    if !together {
                        break;
                    }
                    end += PAGE;
                }
                let (from, count) = (scratch + (page - chunk), (end - page) / PAGE);
                match first {
                    Some((to, access)) => {
                        // SAFETY: the scratch area holds the bytes; they take the place of the
                        // pool's page at the guest address in one step, and the scratch area
                        // keeps an empty mapping.
                        unsafe {
                            protect(from, end - page, protection(access))?;
                            move_pages(from, end - page, to, true)?;
                        }
                        let place = Place::Guest {
                            guest: to,
                            parked: false,
                        };
                        self.owned.put(page, count, place);
                    }
                    None => {
                        // SAFETY: as above, onto the places on the shelf.
                        unsafe { self.shelf.put(from, page, end - page)? };
                        self.owned.put(page, count, Place::Shelf);
                    }
                }
                page = end;
            }
            chunk += len;
        }
        for (start, run) in mapped {
            self.runs.forget(start, run.pages);
            let from = Source::Own;
            self.runs.insert(start, Run { from, ..run });
        }
        Ok(())
    }
}

fn run(pages: u64, from: Source, at: u64, access: Access) -> Run {
    Run {
        pages,
        from,
        at,
        access,
    }
}
