//! A process's own pages on Windows: private memory, reserved whole and committed by the page.

use std::io::{Error, Result};
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};

pub(crate) struct Reserved {
    base: *mut u8,
    /// The range was reserved for this process by the kernel's, which reads and writes its
    /// pages there: it stays when this value goes, with its pages given back.
    given: Option<usize>,
}

// SAFETY: the addresses are raw memory reached through pointers the callers answer for.
unsafe impl Send for Reserved {}
// SAFETY: as above.
unsafe impl Sync for Reserved {}

impl Reserved {
    pub(crate) fn new(len: usize) -> Result<Self> {
        // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
        let base = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE, PAGE_READWRITE) };
        if base.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(Self {
            base: base.cast(),
            given: None,
        })
    }

    pub(crate) fn given(base: u64, len: usize) -> Self {
        Self {
            base: base as *mut u8,
            given: Some(len),
        }
    }

    pub(crate) fn base(&self) -> *mut u8 {
        self.base
    }

    pub(crate) fn commit(&self, at: usize, len: usize) -> Result<()> {
        // SAFETY: the range is inside the reserved one, as `Own` checked. Pages that are
        // committed already keep their contents.
        let there =
            unsafe { VirtualAlloc(self.base.add(at).cast(), len, MEM_COMMIT, PAGE_READWRITE) };
        if there.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn decommit(&self, at: usize, len: usize) -> Result<()> {
        // A length of 0 would mean the whole range.
        if len == 0 {
            return Ok(());
        }
        // SAFETY: the range is inside the reserved one, as `Own` checked. The caller has
        // detached the pages, and nothing reads them any more.
        let done = unsafe { VirtualFree(self.base.add(at).cast(), len, MEM_DECOMMIT) };
        if done == 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        if let Some(len) = self.given {
            // Nothing reads the pages any more, and the range stays where the kernel's process
            // knows it is. Pages that were never committed are no failure.
            let _ = self.decommit(0, len);
            return;
        }
        // SAFETY: the range is this value's own, and goes whole.
        unsafe { VirtualFree(self.base.cast(), 0, MEM_RELEASE) };
    }
}
