//! One guest process's address space, as its compartment holds it.
//!
//! The guest's kernel keeps the process's page tables, as on real hardware. They never reach a
//! processor: each entry the kernel writes becomes a [`Change`], and the guest process applies
//! the changes to its compartment before its code runs again.
//!
//! Attaching a page where another is attached replaces it, so a page that gets a private copy
//! or another access costs one call and its neighbours are not touched. Detaching is the
//! expensive call (it grows with the range), so an [`AddressSpace`] remembers what is attached
//! and detaches only that. It also leaves alone what a change finds as it should be: the kernel
//! tells of whole ranges when one page in them changed, as it does of a process that forked.
//!
//! Pages of a host file are attached from views of the file that the address space makes when
//! it needs them and lets go of with their last attached page.
//!
//! A page that only this process uses may be its own memory instead of the pool's. The kernel
//! says so when it maps the page, has it brought into the pool before anybody else reaches it,
//! and says when it is free. Such a page stays while it is not attached: the kernel also
//! detaches a page to learn whether it is used.
//!
//! A compartment may have room for fewer regions than a process has memory in. Then one that
//! was attached gives way to the one that is needed, and comes back when the code touches it.

use crate::file::View;
use crate::own::Own;
use crate::{Access, Pool, PAGE, REGION, VIEW};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// What a compartment does for an address space.
pub trait Attach {
    /// What a call fails with. A view of a file that the host refuses becomes one too.
    type Error: From<std::io::Error>;

    /// Attaches `len` bytes of host memory at `guest`, for the code to use as `access` says.
    /// Whatever was attached there before is replaced.
    ///
    /// # Safety
    ///
    /// `memory` is page aligned and stays valid until it is detached.
    unsafe fn attach(
        &self,
        guest: u64,
        memory: *mut u8,
        len: usize,
        access: Access,
    ) -> Result<(), Self::Error>;

    /// Detaches the `len` bytes at `guest`, all of which are attached. They may be part of
    /// what one call attached, or what several did.
    fn detach(&self, guest: u64, len: usize) -> Result<(), Self::Error>;

    /// Whether `error` is an attach's that found no room for one more [`REGION`]. A compartment
    /// may hold fewer of them at a time than a process has addresses for.
    fn is_full(_error: &Self::Error) -> bool {
        false
    }

    /// The regions that begin at `regions` have nothing attached any more, and their room may
    /// go to others.
    fn vacate(&self, _regions: &[u64]) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// One change the kernel makes to a process's address space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// `pages` pages of the pool from `at` appear at `guest`, replacing what was there. The
    /// same change with another `access` is how a page becomes read-only or writable again.
    Map {
        guest: u64,
        pages: u64,
        at: u64,
        access: Access,
    },
    /// `pages` pages of a host file from byte `at` appear at `guest`, replacing what was there.
    /// `file` is this process's handle of the file's memory ([`crate::FileMemory`]).
    MapFile {
        guest: u64,
        pages: u64,
        file: u32,
        at: u64,
        access: Access,
    },
    /// `pages` pages appear at `guest`, replacing what was there, and are this process's own
    /// memory. `at` is where the kernel has them in the pool, whose memory they do not use. The
    /// first time, and after a [`Change::Bring`] or a [`Change::Drop`], they are zeros.
    MapOwn {
        guest: u64,
        pages: u64,
        at: u64,
        access: Access,
    },
    /// Nothing is at `guest` for `pages` pages any more.
    Unmap { guest: u64, pages: u64 },
    /// The process's own pages that the kernel has at `at` move into the pool, with what is in
    /// them. Those that are attached are at `guest`, and stay so, from the pool. The pool's
    /// pages are committed. This comes before anybody but the process uses them, and before
    /// the process ends or runs another program, which its own pages do not outlive.
    Bring { guest: u64, pages: u64, at: u64 },
    /// The process's own pages that the kernel has at `at` are free, and what is in them is
    /// lost. They are not attached any more.
    Drop { pages: u64, at: u64 },
}

/// What an attached page is a page of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Pool,
    Own,
    File(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    pages: u64,
    from: Source,
    at: u64,
    access: Access,
}

/// Which view of a file: the file, where the view begins in it, and whether it may be written.
type ViewKey = (u32, u64, bool);

/// The parts of a file's pages that are each in one view: the view, where the part begins in
/// the file, and its bytes.
fn parts(file: u32, run: Run) -> impl Iterator<Item = (ViewKey, u64, u64)> {
    let end = run.at + run.pages * PAGE;
    let mut at = run.at;
    std::iter::from_fn(move || {
        let view = at - at % VIEW;
        let part = (view + VIEW).min(end) - at;
        let here = (at < end).then_some(((file, view, run.access.write), at, part));
        at += part;
        here
    })
}

/// The parts of `run` at `guest` that are each in one region.
fn regions(guest: u64, run: Run) -> impl Iterator<Item = (u64, Run)> {
    let end = guest + run.pages * PAGE;
    let mut from = guest;
    std::iter::from_fn(move || {
        let to = (from - from % REGION + REGION).min(end);
        let part = Run {
            pages: (to - from) / PAGE,
            at: run.at + (from - guest),
            ..run
        };
        let here = (from < end).then_some((from, part));
        from = to;
        here
    })
}

/// What is attached to one compartment, and from where.
pub struct AddressSpace {
    pool: Arc<Pool>,
    // The process's own pages, once it has one.
    own: Option<Own>,
    // By guest address, the ranges that are attached now.
    runs: BTreeMap<u64, Run>,
    // The views of files that pages are attached from, each with how many.
    views: BTreeMap<ViewKey, (View, u64)>,
    // Where the regions begin that the compartment holds a room for.
    housed: BTreeSet<u64>,
    // The regions whose pages gave way to others: `runs` has the pages, the compartment none.
    away: BTreeSet<u64>,
    // The region that gave way last. The next one is the next in order.
    gave_way: u64,
}

impl AddressSpace {
    /// An empty address space over `pool`.
    pub fn new(pool: Arc<Pool>) -> Self {
        Self {
            pool,
            own: None,
            runs: BTreeMap::new(),
            views: BTreeMap::new(),
            housed: BTreeSet::new(),
            away: BTreeSet::new(),
            gave_way: 0,
        }
    }

    /// Brings back the region of `address` if its pages gave way to others. The code's touch
    /// of one is then no fault of the kernel's to settle: the code touches it again.
    pub fn bring_back<T: Attach>(&mut self, to: &T, address: u64) -> Result<bool, T::Error> {
        let region = address - address % REGION;
        if !self.away.remove(&region) {
            return Ok(false);
        }
        for (start, run) in self.within(region) {
            self.house(to, start, run)?;
        }
        Ok(true)
    }

    /// What is in the region that begins at `region`, cut at its ends.
    fn within(&self, region: u64) -> Vec<(u64, Run)> {
        let first = self.runs.range(..=region).next_back();
        let first = first.map_or(region, |(&start, _)| start);
        self.runs
            .range(first..region.saturating_add(REGION))
            .flat_map(|(&start, &run)| regions(start, run))
            .filter(|(start, _)| start - start % REGION == region)
            .collect()
    }

    /// Attaches `run`, which is in one region and whose views are there, and makes room for
    /// its region when the compartment has none left.
    fn house<T: Attach>(&mut self, to: &T, start: u64, run: Run) -> Result<(), T::Error> {
        let region = start - start % REGION;
        if let Err(error) = self.attach(to, start, run) {
            if !T::is_full(&error) || !self.make_room(to, region)? {
                return Err(error);
            }
            self.attach(to, start, run)?;
        }
        self.housed.insert(region);
        Ok(())
    }

    fn attach<T: Attach>(&self, to: &T, start: u64, run: Run) -> Result<(), T::Error> {
        match run.from {
            // SAFETY: the pages are inside the pool, which this address space keeps alive,
            // and the pool's view does not move.
            Source::Pool => unsafe {
                let len = (run.pages * PAGE) as usize;
                to.attach(start, self.pool.address(run.at), len, run.access)
            },
            Source::Own => {
                let Some(own) = &self.own else {
                    return Err(std::io::Error::other("the process has no pages of its own").into());
                };
                // SAFETY: the pages were made when the run was, and stay until the kernel drops
                // them or has them brought, which detaches them first.
                unsafe {
                    let len = (run.pages * PAGE) as usize;
                    to.attach(start, own.address(run.at), len, run.access)
                }
            }
            Source::File(file) => {
                for (key, at, len) in parts(file, run) {
                    let view = &self.views[&key].0;
                    // SAFETY: the bytes are inside the view, which was checked when its pages
                    // were counted, and which is kept until its last page is detached.
                    unsafe {
                        let memory = view.base().add((at - key.1) as usize);
                        to.attach(start + (at - run.at), memory, len as usize, run.access)?;
                    }
                }
                Ok(())
            }
        }
    }

    /// Has regions of the compartment give up their room: those with no page left, or else
    /// the next in order that is not `needed`. Says whether one did.
    fn make_room<T: Attach>(&mut self, to: &T, needed: u64) -> Result<bool, T::Error> {
        let housed = self
            .housed
            .iter()
            .copied()
            .filter(|&region| region != needed);
        let mut leaving: Vec<u64> = housed
            .clone()
            .filter(|&region| self.within(region).is_empty())
            .collect();
        if leaving.is_empty() {
            let next = housed.clone().find(|&region| region > self.gave_way);
            let Some(region) = next.or_else(|| housed.clone().next()) else {
                return Ok(false);
            };
            for (start, run) in self.within(region) {
                to.detach(start, (run.pages * PAGE) as usize)?;
            }
            self.away.insert(region);
            self.gave_way = region;
            leaving.push(region);
        }
        to.vacate(&leaving)?;
        for region in leaving {
            self.housed.remove(&region);
        }
        Ok(true)
    }

    /// Detaches `len` bytes from `start`, without what is away.
    fn detach<T: Attach>(&self, to: &T, start: u64, len: u64) -> Result<(), T::Error> {
        if self.away.is_empty() {
            return to.detach(start, len as usize);
        }
        let mut from = start;
        while from < start + len {
            let region = from - from % REGION;
            let end = (region + REGION).min(start + len);
            if !self.away.contains(&region) {
                to.detach(from, (end - from) as usize)?;
            }
            from = end;
        }
        Ok(())
    }

    /// Where the page at `guest` is in what it comes from (the pool, or a file), and the access,
    /// if a page is there.
    pub fn lookup(&self, guest: u64) -> Option<(u64, Access)> {
        let page = guest - guest % PAGE;
        let (&start, run) = self.runs.range(..=page).next_back()?;
        (page < start + run.pages * PAGE).then(|| (run.at + (page - start), run.access))
    }

    /// How many pages are attached.
    pub fn pages(&self) -> u64 {
        self.runs.values().map(|run| run.pages).sum()
    }

    /// Applies the kernel's changes, in order, to the compartment `to`.
    ///
    /// A mapping over pages that are attached replaces them: they are detached and the new
    /// ones attached. Pages the mapping finds already there, with the same access, stay as
    /// they are. Between the two the pages are not there, so another thread of the
    /// process that touches them just then leaves its compartment with a fault for a page the
    /// kernel has mapped. The kernel answers such a fault by letting the thread go on, as it
    /// does for any fault it finds already settled.
    ///
    /// # Panics
    ///
    /// When a change is not in whole pages or names pages outside the pool. The kernel's
    /// process sends neither, so the queue it came from is broken and the process cannot go
    /// on.
    pub fn apply<T: Attach>(&mut self, to: &T, changes: &[Change]) -> Result<(), T::Error> {
        for &change in changes {
            match change {
                Change::Map {
                    guest,
                    pages,
                    at,
                    access,
                } => {
                    assert!(guest % PAGE == 0 && at % PAGE == 0 && pages > 0);
                    let end = pages.checked_mul(PAGE).and_then(|len| at.checked_add(len));
                    assert!(end.is_some_and(|end| end <= self.pool.len()));
                    assert!(guest.checked_add(pages * PAGE).is_some());
                    let from = Source::Pool;
                    self.put(
                        to,
                        guest,
                        Run {
                            pages,
                            from,
                            at,
                            access,
                        },
                    )?;
                }
                Change::MapFile {
                    guest,
                    pages,
                    file,
                    at,
                    access,
                } => {
                    assert!(guest % PAGE == 0 && at % PAGE == 0 && pages > 0);
                    let len = pages.checked_mul(PAGE);
                    assert!(len.is_some_and(|len| {
                        at.checked_add(len).is_some() && guest.checked_add(len).is_some()
                    }));
                    let from = Source::File(file);
                    self.put(
                        to,
                        guest,
                        Run {
                            pages,
                            from,
                            at,
                            access,
                        },
                    )?;
                }
                Change::MapOwn {
                    guest,
                    pages,
                    at,
                    access,
                } => {
                    assert!(guest % PAGE == 0 && pages > 0);
                    assert!(self.in_pool(at, pages));
                    assert!(guest.checked_add(pages * PAGE).is_some());
                    let from = Source::Own;
                    self.put(
                        to,
                        guest,
                        Run {
                            pages,
                            from,
                            at,
                            access,
                        },
                    )?;
                }
                Change::Bring { guest, pages, at } => {
                    assert!(guest % PAGE == 0 && self.in_pool(at, pages));
                    assert!(guest.checked_add(pages * PAGE).is_some());
                    self.bring(to, guest, pages, at)?;
                }
                Change::Drop { pages, at } => {
                    assert!(self.in_pool(at, pages));
                    if let Some(own) = &self.own {
                        own.drop_pages(at, pages * PAGE)?;
                    }
                }
                Change::Unmap { guest, pages } => {
                    assert!(guest % PAGE == 0 && pages > 0);
                    assert!(pages
                        .checked_mul(PAGE)
                        .and_then(|len| guest.checked_add(len))
                        .is_some());
                    self.take(to, guest, pages)?;
                }
            }
        }
        Ok(())
    }

    fn in_pool(&self, at: u64, pages: u64) -> bool {
        let end = pages.checked_mul(PAGE).and_then(|len| at.checked_add(len));
        at % PAGE == 0 && pages > 0 && end.is_some_and(|end| end <= self.pool.len())
    }

    /// Moves the process's own pages at `at` into the pool. Those that are attached are at
    /// `guest`.
    fn bring<T: Attach>(
        &mut self,
        to: &T,
        guest: u64,
        pages: u64,
        at: u64,
    ) -> Result<(), T::Error> {
        let Some(own) = &self.own else {
            return Err(std::io::Error::other("the process has no pages of its own").into());
        };
        let len = pages * PAGE;
        // A page the process was told of and never had attached is zeros.
        own.have(at, len)?;
        let attached: Vec<(u64, Run)> = self
            .attached(guest, pages)
            .into_iter()
            .filter(|(start, run)| run.from == Source::Own && run.at == at + (start - guest))
            .collect();
        // Detached first, so that no thread of the process writes to what is copied.
        for &(start, run) in &attached {
            self.take(to, start, run.pages)?;
        }
        if let Some(own) = &self.own {
            // SAFETY: both are `len` bytes of whole pages that are there, one in the pool and
            // one not, and nothing is attached to write to them meanwhile.
            unsafe {
                std::ptr::copy_nonoverlapping(own.address(at), self.pool.address(at), len as usize);
            }
            own.drop_pages(at, len)?;
            // The copy made this process hold the pool's pages. It holds those it attaches.
            self.pool.let_go(at, len);
        }
        for (start, run) in attached {
            let from = Source::Pool;
            self.put(to, start, Run { from, ..run })?;
        }
        Ok(())
    }

    /// What is attached in `pages` pages from `guest`, cut at the ends.
    fn attached(&self, guest: u64, pages: u64) -> Vec<(u64, Run)> {
        let end = guest + pages * PAGE;
        let first = self.runs.range(..=guest).next_back();
        let first = first.map_or(guest, |(&start, _)| start);
        self.runs
            .range(first..end)
            .filter_map(|(&start, run)| {
                let (from, to) = (start.max(guest), (start + run.pages * PAGE).min(end));
                let part = |to: u64| Run {
                    pages: (to - from) / PAGE,
                    at: run.at + (from - start),
                    ..*run
                };
                (from < to).then(|| (from, part(to)))
            })
            .collect()
    }

    /// Attaches what of `wanted` is not at `guest` yet.
    fn put<T: Attach>(&mut self, to: &T, guest: u64, wanted: Run) -> Result<(), T::Error> {
        for (start, run) in self.differing(guest, wanted) {
            // What is attached there goes first. A hypervisor may keep both when pages are
            // attached over attached ones, and a later detach then takes only one of them away
            // (Windows Server 2025's does; Windows 11 build 26300 replaces).
            self.take(to, start, run.pages)?;
            match run.from {
                Source::Pool => {}
                Source::Own => {
                    let own = match &mut self.own {
                        Some(own) => own,
                        none => none.insert(Own::beside(self.pool.len())?),
                    };
                    own.have(run.at, run.pages * PAGE)?;
                }
                Source::File(file) => {
                    for (key, at, len) in parts(file, run) {
                        self.view(key, at - key.1, len)?;
                    }
                }
            }
            for (start, part) in regions(start, run) {
                self.bring_back(to, start)?;
                self.house(to, start, part)?;
                // Known as each is attached: the next one may need this one's room.
                self.runs.insert(start, part);
            }
        }
        Ok(())
    }

    /// Detaches what is attached in `pages` pages from `guest`.
    fn take<T: Attach>(&mut self, to: &T, guest: u64, pages: u64) -> Result<(), T::Error> {
        for (start, run) in self.forget(guest, pages) {
            self.detach(to, start, run.pages * PAGE)?;
            let file = match run.from {
                Source::File(file) => file,
                Source::Pool => {
                    self.pool.let_go(run.at, run.pages * PAGE);
                    continue;
                }
                // The page is there until the kernel drops it.
                Source::Own => continue,
            };
            for (key, _, len) in parts(file, run) {
                if let Entry::Occupied(mut view) = self.views.entry(key) {
                    view.get_mut().1 -= len / PAGE;
                    if view.get().1 == 0 {
                        view.remove();
                    }
                }
            }
        }
        Ok(())
    }

    /// Counts the `len` bytes at `at` of a view as attached, and makes the view if it is the
    /// first to need it.
    fn view(&mut self, key: ViewKey, at: u64, len: u64) -> std::io::Result<()> {
        let inside = |view: &View| {
            if at + len <= view.len() {
                return Ok(());
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the pages are past the end of the file",
            ))
        };
        // A view is kept only with a page attached from it: it keeps the host from shortening
        // the file.
        let pages = match self.views.entry(key) {
            Entry::Occupied(view) => {
                inside(&view.get().0)?;
                &mut view.into_mut().1
            }
            Entry::Vacant(place) => {
                let view = View::of(key.0, key.1, key.2)?;
                inside(&view)?;
                &mut place.insert((view, 0)).1
            }
        };
        *pages += len / PAGE;
        Ok(())
    }

    /// Detaches everything from the compartment `to`. The process's own pages are gone with it.
    pub fn clear<T: Attach>(&mut self, to: &T) -> Result<(), T::Error> {
        self.detach_all(to)?;
        self.views.clear();
        self.own = None;
        Ok(())
    }

    fn detach_all<T: Attach>(&mut self, to: &T) -> Result<(), T::Error> {
        let attached = std::mem::take(&mut self.runs);
        let mut runs = attached
            .iter()
            .map(|(&start, run)| (start, start + run.pages * PAGE));
        let Some((mut start, mut end)) = runs.next() else {
            return Ok(());
        };
        // Ranges that touch go in one call: each call costs much more than its pages do.
        for (next, next_end) in runs {
            if next != end {
                self.detach(to, start, end - start)?;
                start = next;
            }
            end = next_end;
        }
        self.detach(to, start, end - start)?;
        self.away.clear();
        for run in attached.values().filter(|run| run.from == Source::Pool) {
            self.pool.let_go(run.at, run.pages * PAGE);
        }
        Ok(())
    }

    /// The parts of `wanted` at `guest` that are not attached just so already.
    fn differing(&self, guest: u64, wanted: Run) -> Vec<(u64, Run)> {
        let end = guest + wanted.pages * PAGE;
        let first = self
            .runs
            .range(..=guest)
            .next_back()
            .map_or(guest, |(&start, _)| start);
        let part = |from: u64, to: u64| {
            let run = Run {
                pages: (to - from) / PAGE,
                at: wanted.at + (from - guest),
                ..wanted
            };
            (from, run)
        };
        let mut parts = Vec::new();
        let mut from = guest;
        for (&start, run) in self.runs.range(first..end) {
            let (same_from, same_to) = (start.max(guest), (start + run.pages * PAGE).min(end));
            let same = same_from < same_to
                && (run.from, run.access) == (wanted.from, wanted.access)
                && run.at + (same_from - start) == wanted.at + (same_from - guest);
            if same {
                if from < same_from {
                    parts.push(part(from, same_from));
                }
                from = same_to;
            }
        }
        if from < end {
            parts.push(part(from, end));
        }
        parts
    }

    /// Forgets what is attached in `pages` pages from `guest`, and returns the pieces that
    /// were, each with where it starts.
    fn forget(&mut self, guest: u64, pages: u64) -> Vec<(u64, Run)> {
        let end = guest + pages * PAGE;
        let first = self
            .runs
            .range(..guest)
            .next_back()
            .filter(|(&start, run)| start + run.pages * PAGE > guest)
            .map_or(guest, |(&start, _)| start);
        let touched: Vec<(u64, Run)> = self
            .runs
            .range(first..end)
            .map(|(&start, &run)| (start, run))
            .collect();
        let mut pieces = Vec::with_capacity(touched.len());
        for (start, run) in touched {
            self.runs.remove(&start);
            let run_end = start + run.pages * PAGE;
            if start < guest {
                let left = Run {
                    pages: (guest - start) / PAGE,
                    ..run
                };
                self.runs.insert(start, left);
            }
            if run_end > end {
                let right = Run {
                    pages: (run_end - end) / PAGE,
                    at: run.at + (end - start),
                    ..run
                };
                self.runs.insert(end, right);
            }
            let (from, to) = (start.max(guest), run_end.min(end));
            let piece = Run {
                pages: (to - from) / PAGE,
                at: run.at + (from - start),
                ..run
            };
            pieces.push((from, piece));
        }
        pieces
    }
}
