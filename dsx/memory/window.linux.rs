//! A window on Linux: addresses from `mmap` with nothing behind them, over which a part of
//! the pool's file is mapped where the kernel asks.

use crate::Access;
use std::io::{Error, Result};

pub(crate) struct Range {
    base: *mut u8,
    len: usize,
}

// SAFETY: the range is raw addresses reached through pointers the callers answer for.
unsafe impl Send for Range {}
// SAFETY: as above.
unsafe impl Sync for Range {}

impl Range {
    pub(crate) fn reserve(len: u64) -> Result<Self> {
        // SAFETY: a new mapping anywhere the host chooses; nothing of this process is touched.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len as usize,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(Self {
            base: base.cast(),
            len: len as usize,
        })
    }

    pub(crate) fn base(&self) -> *mut u8 {
        self.base
    }

    pub(crate) fn show(
        &self,
        at: u64,
        pool: usize,
        from: u64,
        len: u64,
        access: Access,
    ) -> Result<()> {
        let mut protection = libc::PROT_READ;
        if access.write {
            protection |= libc::PROT_WRITE;
        }
        if access.execute {
            protection |= libc::PROT_EXEC;
        }
        // SAFETY: the range is inside this window, as `Window` checked, so the mapping
        // replaces only what the window had there.
        let shown = unsafe {
            libc::mmap(
                self.base.add(at as usize).cast(),
                len as usize,
                protection,
                libc::MAP_SHARED | libc::MAP_FIXED,
                pool as libc::c_int,
                from as libc::off_t,
            )
        };
        if shown == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    /// Makes the `len` bytes from `at` memory of this process's own.
    pub(crate) fn own(&self, at: u64, len: u64) -> Result<()> {
        // SAFETY: the range is inside this window, as `Window` checked, and shows nothing.
        let made = unsafe {
            libc::mmap(
                self.base.add(at as usize).cast(),
                len as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED,
                -1,
                0,
            )
        };
        if made == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        // A huge page would hold what lies between the few pages that are used.
        // SAFETY: the range is the one just mapped; the call changes only what it is made of.
        unsafe {
            libc::madvise(made, len as usize, libc::MADV_NOHUGEPAGE);
        }
        Ok(())
    }

    pub(crate) fn discard(&self, at: u64, len: u64) -> Result<()> {
        // SAFETY: the range is in the window's own memory, as `Window` checked, and the caller
        // has no use for what is in it.
        let gone = unsafe {
            libc::madvise(
                self.base.add(at as usize).cast(),
                len as usize,
                libc::MADV_DONTNEED,
            )
        };
        match gone {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    }

    pub(crate) fn hide(&self, at: u64, len: u64) -> Result<()> {
        // SAFETY: as in `show`: the range is inside this window.
        let hidden = unsafe {
            libc::mmap(
                self.base.add(at as usize).cast(),
                len as usize,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED,
                -1,
                0,
            )
        };
        if hidden == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Range {
    fn drop(&mut self) {
        // SAFETY: the range is this value's own.
        unsafe {
            libc::munmap(self.base.cast(), self.len);
        }
    }
}
