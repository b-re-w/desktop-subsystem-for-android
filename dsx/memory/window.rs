//! A window: a range of addresses in which pages of a pool are shown a second time.
//!
//! A guest's kernel that runs as code of the host process reads its memory at the pool's own
//! addresses, where the pages are in order. It also wants runs of addresses whose pages are
//! not in order (a large allocation made of whatever pages were free). The window is that
//! range: the kernel picks an address in it, and the host shows the page there as well. Both
//! addresses are the same memory.

use crate::{Pool, PAGE};
use std::io::{Error, ErrorKind, Result};

#[cfg_attr(windows, path = "window.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "window.linux.rs")]
mod host;

/// A range of this process's addresses that shows pages of pools.
pub struct Window {
    host: host::Range,
    len: u64,
}

impl Window {
    /// `len` bytes of addresses, a whole number of pages, that show nothing yet. An address
    /// that shows nothing cannot be read or written.
    pub fn reserve(len: u64) -> Result<Self> {
        if len == 0 || len % PAGE != 0 {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "a window is a whole number of pages",
            ));
        }
        Ok(Self {
            host: host::Range::reserve(len)?,
            len,
        })
    }

    /// Where the window begins in this process.
    pub fn address(&self) -> *mut u8 {
        self.host.base()
    }

    /// How many bytes of addresses the window has.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the window has no addresses. It never has none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn check(&self, at: u64, len: u64) -> Result<()> {
        match at.checked_add(len) {
            Some(end) if end <= self.len && at % PAGE == 0 && len % PAGE == 0 => Ok(()),
            _ => Err(Error::new(
                ErrorKind::InvalidInput,
                "the range is not whole pages inside the window",
            )),
        }
    }

    /// Shows the `len` bytes of `pool` from `from` at `at` in the window, for reading, and for
    /// writing when `write` says so. All three are whole pages. Whatever those addresses
    /// showed before, they show these pages now. One that already showed its page that way is
    /// left as it is, so a thread may go on using it meanwhile. The pool's pages are committed ones, and the
    /// pool outlives what is shown of it.
    pub fn show(&self, at: u64, pool: &Pool, from: u64, len: u64, write: bool) -> Result<()> {
        self.check(at, len)?;
        match from.checked_add(len) {
            Some(end) if end <= pool.len() && from % PAGE == 0 => {}
            _ => {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "the pages are not inside the pool",
                ))
            }
        }
        self.host.show(at, pool.handle(), from, len, write)
    }

    /// Makes the `len` bytes of addresses from `at` show nothing again. Addresses that showed
    /// nothing stay so.
    pub fn hide(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len)?;
        self.host.hide(at, len)
    }
}
