//! One guest process's address space, as its host process holds it.
//!
//! The guest's kernel keeps the process's page tables, as on real hardware. They never reach a
//! processor: each entry the kernel writes becomes a [`Change`], and the guest process applies
//! the changes before its code runs again.
//!
//! An [`AddressSpace`] remembers what is there, and leaves alone what a change finds as it
//! should be: the kernel tells of whole ranges when one page in them changed, as it does of a
//! process that forked. Other threads of the process may run their code meanwhile.
//!
//! A page that only this process uses may be its own memory instead of the pool's. The kernel
//! says so when it maps the page ([`Change::MapOwn`]), has it brought into the pool before
//! anybody else reaches it ([`Change::Bring`]), and says when it is free ([`Change::Drop`]).
//! Such a page stays while it is not mapped: the kernel also unmaps a page to learn whether it
//! is used.
//!
//! What is the same on every host is here: the changes, and which ranges of the guest's
//! addresses hold what. How a host puts a page at a guest address is its own:
//!
//! - On a host with compartments (Windows), the guest's code runs in a compartment, and the
//!   process attaches its memory there ([`Attach`]): pieces of the pool it was given
//!   ([`Change::Give`], [`Change::Take`]), its own pages, and views of files.
//! - On Linux, the guest's code runs in the host process itself, at its own addresses. A page of
//!   the pool is mapped from the pool's file at the guest address, a page of the process's own
//!   is its private memory right there, and a page of a file is mapped from the file. Nothing is
//!   given or taken, and no thread has anything to forget: the host's page tables are the
//!   process's.

pub use crate::attach::{Attach, Memory};
use crate::{Access, PAGE, VIEW};
use std::collections::BTreeMap;

#[cfg_attr(windows, path = "space.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "space.linux.rs")]
mod host;
pub use host::*;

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
    /// The opposite of [`Change::Bring`]: the pool's pages at `at`, which this process alone
    /// uses, move into its own memory at `at`, with what is in them. Those that are attached are
    /// at `guest`, and stay so, from its own memory. The kernel does not touch the pages meanwhile.
    Home { guest: u64, pages: u64, at: u64 },
    /// The process is given the piece of the pool that holds `at` ([`crate::Pool::piece`]):
    /// `handle` is its own handle of it, which it is to close. It comes before any change that has
    /// the process reach a page of that piece.
    Give { at: u64, handle: u64 },
    /// The process lets go of the piece of the pool that holds `at`. Nothing of it is attached
    /// any more.
    Take { at: u64 },
}

impl Change {
    /// Refuses a change that is not in whole pages or names pages outside a pool of `pool_len`
    /// bytes. The kernel's process sends neither, so the queue it came from is broken and the
    /// process cannot go on.
    pub(crate) fn check(&self, pool_len: u64) {
        let in_pool = |at: u64, pages: u64| {
            let end = pages.checked_mul(PAGE).and_then(|len| at.checked_add(len));
            at % PAGE == 0 && pages > 0 && end.is_some_and(|end| end <= pool_len)
        };
        match *self {
            Change::Map {
                guest, pages, at, ..
            } => {
                assert!(guest % PAGE == 0 && at % PAGE == 0 && pages > 0);
                let end = pages.checked_mul(PAGE).and_then(|len| at.checked_add(len));
                assert!(end.is_some_and(|end| end <= pool_len));
                assert!(guest.checked_add(pages * PAGE).is_some());
            }
            Change::MapFile {
                guest, pages, at, ..
            } => {
                assert!(guest % PAGE == 0 && at % PAGE == 0 && pages > 0);
                let len = pages.checked_mul(PAGE);
                assert!(len.is_some_and(|len| {
                    at.checked_add(len).is_some() && guest.checked_add(len).is_some()
                }));
            }
            Change::MapOwn {
                guest, pages, at, ..
            } => {
                assert!(guest % PAGE == 0 && pages > 0);
                assert!(in_pool(at, pages));
                assert!(guest.checked_add(pages * PAGE).is_some());
            }
            Change::Bring { guest, pages, at } | Change::Home { guest, pages, at } => {
                assert!(guest % PAGE == 0 && in_pool(at, pages));
                assert!(guest.checked_add(pages * PAGE).is_some());
            }
            Change::Drop { pages, at } => assert!(in_pool(at, pages)),
            Change::Give { at, .. } | Change::Take { at } => {
                assert!(at % VIEW == 0 && at < pool_len);
            }
            Change::Unmap { guest, pages } => {
                assert!(guest % PAGE == 0 && pages > 0);
                assert!(pages
                    .checked_mul(PAGE)
                    .and_then(|len| guest.checked_add(len))
                    .is_some());
            }
        }
    }
}

/// What an attached page is a page of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Pool,
    Own,
    File(u32),
}

/// Pages that lie together at the guest's addresses and in what they come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) pages: u64,
    pub(crate) from: Source,
    pub(crate) at: u64,
    pub(crate) access: Access,
}

/// By guest address, the ranges that are attached now.
#[derive(Default)]
pub(crate) struct Runs(BTreeMap<u64, Run>);

impl Runs {
    /// Writes down `run` as attached at `start`, where nothing is now.
    pub(crate) fn insert(&mut self, start: u64, run: Run) {
        self.0.insert(start, run);
    }

    /// Takes every run, and leaves none.
    pub(crate) fn take_all(&mut self) -> BTreeMap<u64, Run> {
        std::mem::take(&mut self.0)
    }

    /// The run that holds the page at `guest`, with where it starts.
    pub(crate) fn holding(&self, guest: u64) -> Option<(u64, Run)> {
        let page = guest - guest % PAGE;
        let (&start, &run) = self.0.range(..=page).next_back()?;
        (page < start + run.pages * PAGE).then_some((start, run))
    }

    /// Where the page at `guest` is in what it comes from, and the access, if a page is there.
    pub(crate) fn lookup(&self, guest: u64) -> Option<(u64, Access)> {
        let page = guest - guest % PAGE;
        let (start, run) = self.holding(page)?;
        Some((run.at + (page - start), run.access))
    }

    /// How many pages are attached.
    pub(crate) fn pages(&self) -> u64 {
        self.0.values().map(|run| run.pages).sum()
    }

    /// What is attached in `pages` pages from `guest`, cut at the ends.
    pub(crate) fn attached(&self, guest: u64, pages: u64) -> Vec<(u64, Run)> {
        let end = guest + pages * PAGE;
        let first = self.0.range(..=guest).next_back();
        let first = first.map_or(guest, |(&start, _)| start);
        self.0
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

    /// The parts of `wanted` at `guest` that are not attached just so already.
    pub(crate) fn differing(&self, guest: u64, wanted: Run) -> Vec<(u64, Run)> {
        let end = guest + wanted.pages * PAGE;
        let first = self
            .0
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
        for (&start, run) in self.0.range(first..end) {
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
    pub(crate) fn forget(&mut self, guest: u64, pages: u64) -> Vec<(u64, Run)> {
        let end = guest + pages * PAGE;
        let first = self
            .0
            .range(..guest)
            .next_back()
            .filter(|(&start, run)| start + run.pages * PAGE > guest)
            .map_or(guest, |(&start, _)| start);
        let touched: Vec<(u64, Run)> = self
            .0
            .range(first..end)
            .map(|(&start, &run)| (start, run))
            .collect();
        let mut pieces = Vec::with_capacity(touched.len());
        for (start, run) in touched {
            self.0.remove(&start);
            let run_end = start + run.pages * PAGE;
            if start < guest {
                let left = Run {
                    pages: (guest - start) / PAGE,
                    ..run
                };
                self.0.insert(start, left);
            }
            if run_end > end {
                let right = Run {
                    pages: (run_end - end) / PAGE,
                    at: run.at + (end - start),
                    ..run
                };
                self.0.insert(end, right);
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
