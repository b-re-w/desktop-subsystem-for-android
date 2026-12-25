//! A table of the kernel's process that is as long as the guest's memory asks for, and takes the
//! host's memory only for the parts of it that are in use.
//!
//! It reads as zeros where nothing was written. A part is there from [`Table::have`] until
//! [`Table::let_go`], and only such a part may be touched: a host may keep a page's memory for a
//! read of it alone (Windows does, and so does macOS), and Windows sets memory aside for a page
//! from the moment it can be touched.

use std::io::Result;

#[cfg_attr(windows, path = "table.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "table.linux.rs")]
#[cfg_attr(target_os = "macos", path = "table.macos.rs")]
mod host;

/// The addresses of a table. None of it is there at first.
pub struct Table {
    base: *mut u8,
    len: usize,
}

// SAFETY: the addresses are raw memory reached through pointers the callers answer for.
unsafe impl Send for Table {}
// SAFETY: as above.
unsafe impl Sync for Table {}

impl Table {
    /// The least the host gives and takes back of a table, in bytes.
    pub fn part() -> usize {
        host::page()
    }

    /// A table of `len` bytes, of which none is there yet.
    pub fn new(len: usize) -> Result<Self> {
        let len = len.max(1).next_multiple_of(Self::part());
        Ok(Self {
            base: host::reserve(len)?,
            len,
        })
    }

    /// Where the table begins.
    pub fn address(&self) -> *mut u8 {
        self.base
    }

    fn check(&self, at: usize, len: usize) {
        assert!(at % Self::part() == 0 && len % Self::part() == 0 && len != 0);
        assert!(at.checked_add(len).is_some_and(|end| end <= self.len));
    }

    /// Has the `len` bytes from `at`, whole parts, be there. A part that was not reads as zeros;
    /// one that was keeps what is in it. Fails when the host has no memory left for them.
    pub fn have(&self, at: usize, len: usize) -> Result<()> {
        self.check(at, len);
        // SAFETY: the range is inside the table.
        unsafe { host::have(self.base.add(at), len) }
    }

    /// Gives the host back the `len` bytes from `at`, whole parts, with what is in them.
    ///
    /// # Safety
    ///
    /// Nobody touches them from now until [`Table::have`] had them be there again.
    pub unsafe fn let_go(&self, at: usize, len: usize) -> Result<()> {
        self.check(at, len);
        // SAFETY: the range is inside the table, and the caller's contract.
        unsafe { host::let_go(self.base.add(at), len) }
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        // SAFETY: the addresses are this value's own, which nobody has any more.
        unsafe { host::release(self.base, self.len) }
    }
}
