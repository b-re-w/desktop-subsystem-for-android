//! The address spaces of a guest's processes, as the kernel's host keeps them.
//!
//! The kernel keeps every process's page tables, and no processor reads them. Each address
//! space the kernel makes has a counterpart on the host that holds what is attached for the
//! processes that live in it, and the kernel tells the host of every page that appears,
//! changes or goes. [`Spaces`] is what a host answers those calls with.

use dsx_memory::Access;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// What the kernel's host does for the address spaces of the guest's processes. The kernel
/// calls it from its own thread, with a space named by the number [`Spaces::open`] gave.
pub trait Spaces: Sync {
    /// A new, empty address space. `None` when the host cannot hold another, which the
    /// kernel reports to whoever asked for the process as being out of memory.
    fn open(&self) -> Option<u64>;

    /// The kernel has no use for the space any more. Nothing of it is named again.
    fn close(&self, space: u64);

    /// `pages` pages of the kernel's physical memory from byte `at` appear at the address
    /// `guest`, replacing whatever was there, for the process to use as `access` says.
    fn map(&self, space: u64, guest: u64, pages: u64, at: u64, access: Access);

    /// Nothing is at `guest` for `pages` pages any more.
    fn unmap(&self, space: u64, guest: u64, pages: u64);
}

/// A host that holds no guest processes. The kernel starts and runs its own threads; a
/// process it is asked for fails as out of memory.
pub struct NoSpaces;

impl Spaces for NoSpaces {
    fn open(&self) -> Option<u64> {
        None
    }

    fn close(&self, _space: u64) {}

    fn map(&self, _space: u64, _guest: u64, _pages: u64, _at: u64, _access: Access) {}

    fn unmap(&self, _space: u64, _guest: u64, _pages: u64) {}
}

/// One page of an address space: where in the kernel's physical memory it is, and what the
/// process may do with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub at: u64,
    pub access: Access,
}

/// Address spaces kept as a record only: what the kernel said is where, with no process
/// behind it. It shows what a kernel asks of its host, and is what a host without
/// compartments has.
#[derive(Default)]
pub struct Recorded {
    spaces: Mutex<Record>,
}

#[derive(Default)]
struct Record {
    made: u64,
    open: BTreeMap<u64, BTreeMap<u64, Page>>,
}

impl Recorded {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many spaces were ever opened.
    pub fn made(&self) -> u64 {
        self.record().made
    }

    /// The spaces that are open now.
    pub fn open_now(&self) -> Vec<u64> {
        self.record().open.keys().copied().collect()
    }

    /// The pages of `space` by their address, or `None` when no such space is open.
    pub fn pages(&self, space: u64) -> Option<Vec<(u64, Page)>> {
        let record = self.record();
        let pages = record.open.get(&space)?;
        Some(pages.iter().map(|(guest, page)| (*guest, *page)).collect())
    }

    fn record(&self) -> std::sync::MutexGuard<'_, Record> {
        self.spaces.lock().unwrap_or_else(|held| held.into_inner())
    }
}

const PAGE: u64 = crate::room::PAGE as u64;

impl Spaces for Recorded {
    fn open(&self) -> Option<u64> {
        let mut record = self.record();
        record.made += 1;
        let space = record.made;
        record.open.insert(space, BTreeMap::new());
        Some(space)
    }

    fn close(&self, space: u64) {
        self.record().open.remove(&space);
    }

    fn map(&self, space: u64, guest: u64, pages: u64, at: u64, access: Access) {
        if let Some(held) = self.record().open.get_mut(&space) {
            for page in 0..pages {
                held.insert(
                    guest + page * PAGE,
                    Page {
                        at: at + page * PAGE,
                        access,
                    },
                );
            }
        }
    }

    fn unmap(&self, space: u64, guest: u64, pages: u64) {
        if let Some(held) = self.record().open.get_mut(&space) {
            for page in 0..pages {
                held.remove(&(guest + page * PAGE));
            }
        }
    }
}
