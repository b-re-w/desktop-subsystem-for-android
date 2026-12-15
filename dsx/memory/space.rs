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

use crate::file::View;
use crate::{Access, Pool, PAGE, VIEW};
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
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
    /// Nothing is at `guest` for `pages` pages any more.
    Unmap { guest: u64, pages: u64 },
}

/// What an attached page is a page of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Pool,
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

/// What is attached to one compartment, and from where.
pub struct AddressSpace {
    pool: Arc<Pool>,
    // By guest address, the ranges that are attached now.
    runs: BTreeMap<u64, Run>,
    // The views of files that pages are attached from, each with how many.
    views: BTreeMap<ViewKey, (View, u64)>,
}

impl AddressSpace {
    /// An empty address space over `pool`.
    pub fn new(pool: Arc<Pool>) -> Self {
        Self {
            pool,
            runs: BTreeMap::new(),
            views: BTreeMap::new(),
        }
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

    /// Attaches what of `wanted` is not at `guest` yet.
    fn put<T: Attach>(&mut self, to: &T, guest: u64, wanted: Run) -> Result<(), T::Error> {
        for (start, run) in self.differing(guest, wanted) {
            // What is attached there goes first. A hypervisor may keep both when pages are
            // attached over attached ones, and a later detach then takes only one of them away
            // (Windows Server 2025's does; Windows 11 build 26300 replaces).
            self.take(to, start, run.pages)?;
            match run.from {
                // SAFETY: the pages are inside the pool, which this address space keeps alive,
                // and the pool's view does not move.
                Source::Pool => unsafe {
                    to.attach(
                        start,
                        self.pool.address(run.at),
                        (run.pages * PAGE) as usize,
                        run.access,
                    )?;
                },
                Source::File(file) => {
                    for (key, at, len) in parts(file, run) {
                        let memory = self.view(key, at - key.1, len)?;
                        // SAFETY: the bytes are inside the view, which is kept until its last
                        // page is detached.
                        unsafe {
                            to.attach(start + (at - run.at), memory, len as usize, run.access)?
                        };
                    }
                }
            }
            self.runs.insert(start, run);
        }
        Ok(())
    }

    /// Detaches what is attached in `pages` pages from `guest`.
    fn take<T: Attach>(&mut self, to: &T, guest: u64, pages: u64) -> Result<(), T::Error> {
        for (start, run) in self.forget(guest, pages) {
            to.detach(start, (run.pages * PAGE) as usize)?;
            let Source::File(file) = run.from else {
                self.pool.let_go(run.at, run.pages * PAGE);
                continue;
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

    /// Where the `len` bytes at `at` of a view are in this process, counted as attached.
    fn view(&mut self, key: ViewKey, at: u64, len: u64) -> std::io::Result<*mut u8> {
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
        let (view, pages) = match self.views.entry(key) {
            Entry::Occupied(view) => {
                inside(&view.get().0)?;
                view.into_mut()
            }
            Entry::Vacant(place) => {
                let view = View::of(key.0, key.1, key.2)?;
                inside(&view)?;
                place.insert((view, 0))
            }
        };
        *pages += len / PAGE;
        // SAFETY: the bytes are inside the view, as checked above.
        Ok(unsafe { view.base().add(at as usize) })
    }

    /// Detaches everything from the compartment `to`.
    pub fn clear<T: Attach>(&mut self, to: &T) -> Result<(), T::Error> {
        self.detach_all(to)?;
        self.views.clear();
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
                to.detach(start, (end - start) as usize)?;
                start = next;
            }
            end = next_end;
        }
        to.detach(start, (end - start) as usize)?;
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
