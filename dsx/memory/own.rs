//! The pages of a guest process that live in its own host process.
//!
//! A page of the pool is memory the kernel's process and every guest process share, and a host
//! counts shared memory as nobody's. A page that one process alone uses is therefore that
//! process's own memory: the host shows it as the process's, and takes it back, with what was
//! set aside for it, for the cost of one cheap call.
//!
//! Each such page has a place that the page's number in the pool names: the process keeps as
//! many addresses as the pool has bytes, and the page that the kernel calls the one at byte `at`
//! of the pool has its place at byte `at` of them. So nobody keeps a table of where the pages
//! are, and the kernel's process finds one there without asking. The addresses take no memory.
//!
//! - On a host with compartments (Windows), every page of the process's own is at its place,
//!   and the compartment shows it at the guest's addresses.
//! - On Linux, the guest's code runs at the process's own addresses, so a page of its own is at
//!   the guest address it is mapped at. Its place holds it only while it is at no guest address
//!   (the shelf): a place with no page there cannot be read or written at all, so the kernel's
//!   process can tell an empty place from a page of zeros. The address space of that host has the
//!   shelf in the guest process moved and mapped itself (`space.linux.rs`), and what is below is
//!   for the others.

use crate::space::Memory;
use crate::PAGE;
use std::io::Result;

#[cfg_attr(windows, path = "own.mingw.rs")]
#[cfg_attr(target_os = "macos", path = "own.macos.rs")]
mod host;

/// The addresses for a process's own pages, one for each page of the pool.
pub(crate) struct Own {
    host: host::Reserved,
    len: u64,
}

impl Own {
    fn check(&self, at: u64, len: u64) {
        assert!(at % PAGE == 0 && len % PAGE == 0);
        assert!(at.checked_add(len).is_some_and(|end| end <= self.len));
    }

    /// Where the page at `at` is in this process.
    pub(crate) fn address(&self, at: u64) -> *mut u8 {
        assert!(at < self.len, "the page is not one of the pool's");
        // SAFETY: inside the addresses, which are `len` bytes.
        unsafe { self.host.base().add(at as usize) }
    }
}

#[cfg(windows)]
impl Own {
    /// Addresses for the pages of a pool of `len` bytes. None of them holds a page yet.
    pub(crate) fn beside(len: u64) -> Result<Self> {
        Ok(Self {
            host: host::Reserved::new(len as usize)?,
            len,
        })
    }

    /// The addresses from `base` for the pages of a pool of `len` bytes, which the kernel's
    /// process reserved in this one. They stay reserved when the value goes; their pages do not.
    pub(crate) fn given(base: u64, len: u64) -> Self {
        Self {
            host: host::Reserved::given(base, len as usize),
            len,
        }
    }

    /// All the addresses.
    pub(crate) fn memory(&self) -> Memory {
        Memory {
            base: self.host.base(),
            len: self.len,
            write: true,
        }
    }

    /// Has the pages from `at` for `len` bytes be there. One that was not reads as zeros; one
    /// that was keeps what is in it.
    pub(crate) fn have(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len);
        self.host.commit(at as usize, len as usize)
    }

    /// Gives the host back the pages from `at` for `len` bytes, and what is in them.
    pub(crate) fn drop_pages(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len);
        self.host.decommit(at as usize, len as usize)
    }

    /// Gives the host back every page there is, whoever put it there. The addresses stay.
    pub(crate) fn empty(&self) -> Result<()> {
        self.drop_pages(0, self.len)
    }
}

#[cfg(target_os = "macos")]
impl Own {
    /// Places for the pages of a process of a pool of `len` bytes, side by side from the first:
    /// in `entry`, the memory entry the kernel's process made for them. None of them holds a page
    /// yet.
    pub(crate) fn given(entry: u32, len: u64) -> Result<Self> {
        Ok(Self {
            host: host::Reserved::of(entry, len as usize)?,
            len,
        })
    }

    /// As [`Own::given`], in memory that this process makes and no other reaches.
    pub(crate) fn beside(len: u64) -> Result<Self> {
        let entry = crate::mach::make_entry(len.next_multiple_of(crate::mach::host_page()), false)?;
        Self::given(entry, len)
    }

    /// All the places.
    pub(crate) fn memory(&self) -> Memory {
        Memory {
            base: self.host.base(),
            len: self.len.next_multiple_of(crate::mach::host_page()),
            write: true,
        }
    }

    /// Has the pages from `at` for `len` bytes be there. One that was not reads as zeros; one
    /// that was keeps what is in it.
    pub(crate) fn have(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len);
        self.host.commit(at as usize, len as usize)
    }

    /// Gives the host back the pages from `at` for `len` bytes, and what is in them.
    pub(crate) fn drop_pages(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len);
        self.host.decommit(at as usize, len as usize)
    }

    /// Gives the host back every page there is. The places stay, and the entry with them.
    pub(crate) fn empty(&self) -> Result<()> {
        self.host.empty()
    }
}
