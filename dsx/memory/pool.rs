//! The pool: the memory a guest's kernel hands out as pages.
//!
//! The kernel's process makes it, and every guest process opens the same one, so a page has
//! one place in host memory however many processes use it. The pool takes address space for
//! its whole length at once and host memory only for the pages that were committed, so a
//! guest that uses little costs the host little.

use crate::PAGE;
use std::io::{Error, ErrorKind, Result};

#[cfg_attr(windows, path = "pool.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "pool.linux.rs")]
mod host;

/// One process's view of a pool.
pub struct Pool {
    host: host::Section,
    len: u64,
}

impl Pool {
    /// A pool of up to `len` bytes, a whole number of pages. No page of it is committed yet.
    pub fn create(len: u64) -> Result<Self> {
        if len == 0 || len % PAGE != 0 {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "a pool is a whole number of pages",
            ));
        }
        Ok(Self {
            host: host::Section::create(len)?,
            len,
        })
    }

    /// This process's handle of the pool. Another process opens the pool from a handle of its
    /// own to the same thing, which whoever started it gives it ([`crate::Peer::give`]).
    pub fn handle(&self) -> usize {
        self.host.handle()
    }

    /// Opens a pool of `len` bytes from the handle its maker gave.
    ///
    /// # Safety
    ///
    /// `handle` is this process's own handle of a pool of `len` bytes, from [`Pool::handle`]
    /// of the process that made it, and nothing else uses or closes it.
    pub unsafe fn open(handle: usize, len: u64) -> Result<Self> {
        Ok(Self {
            // SAFETY: the caller's contract.
            host: unsafe { host::Section::open(handle, len)? },
            len,
        })
    }

    /// The pool's length in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the pool has no pages. It never has none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn check(&self, at: u64, len: u64) -> Result<()> {
        match at.checked_add(len) {
            Some(end) if end <= self.len => Ok(()),
            _ => Err(Error::new(
                ErrorKind::InvalidInput,
                "the range is not inside the pool",
            )),
        }
    }

    /// Gives the pages that hold `len` bytes from `at` host memory, in every process's view.
    /// The kernel's process does this when it first hands a page out.
    pub fn commit(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len)?;
        let first = at - at % PAGE;
        let end = (at + len).div_ceil(PAGE) * PAGE;
        self.host.commit(first, end - first)
    }

    /// Lets code in the committed pages that hold `len` bytes from `at` run in this process.
    /// A guest's kernel is code in its own memory, so the process that made the pool, which
    /// runs that kernel, may do this; a process that opened the pool may not, and is refused.
    pub fn allow_code(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len)?;
        let first = at - at % PAGE;
        let end = (at + len).div_ceil(PAGE) * PAGE;
        self.host.allow_code(first, end - first)
    }

    /// Gives the host back the memory of the whole pages from `at` for `len` bytes. What was
    /// in them is lost: they read as zeros, stay committed, and take host memory again when
    /// they are next touched. The kernel's process does this when it frees pages.
    ///
    /// The host keeps a page's memory for as long as any process still holds the page, through
    /// its own view of the pool or attached to a compartment. So the pages are detached from
    /// every address space first, which is the order a kernel frees memory in anyway.
    pub fn discard(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len)?;
        if at % PAGE != 0 || len % PAGE != 0 {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "pages are given back whole",
            ));
        }
        if len == 0 {
            return Ok(());
        }
        self.host.discard(at, len)
    }

    /// Where the page at `at` is in this process.
    ///
    /// The address stays valid for as long as the pool lives. Reading or writing through it
    /// is sound only for committed pages, and races with whatever guest code runs on them.
    pub fn address(&self, at: u64) -> *mut u8 {
        assert!(at < self.len, "the page is not inside the pool");
        // SAFETY: `at` is inside the view, which is `len` bytes long.
        unsafe { self.host.base().add(at as usize) }
    }

    /// Copies the committed bytes at `at` out of the pool.
    pub fn read(&self, at: u64, into: &mut [u8]) -> Result<()> {
        self.check(at, into.len() as u64)?;
        // SAFETY: the range is inside the view; the caller names committed pages. Guest code
        // may change them meanwhile, and a copy of raw bytes takes whatever is there.
        unsafe { std::ptr::copy(self.address(at), into.as_mut_ptr(), into.len()) };
        Ok(())
    }

    /// Copies `from` into the committed bytes at `at`.
    pub fn write(&self, at: u64, from: &[u8]) -> Result<()> {
        self.check(at, from.len() as u64)?;
        // SAFETY: as in `read`.
        unsafe { std::ptr::copy(from.as_ptr(), self.address(at), from.len()) };
        Ok(())
    }

    /// Copies `len` bytes inside the pool, from `from` to `to`: what the kernel does when a
    /// write to a shared page gives the writer its own copy.
    pub fn copy(&self, from: u64, to: u64, len: u64) -> Result<()> {
        self.check(from, len)?;
        self.check(to, len)?;
        // SAFETY: both ranges are inside the view; `copy` allows them to overlap.
        unsafe { std::ptr::copy(self.address(from), self.address(to), len as usize) };
        Ok(())
    }
}
