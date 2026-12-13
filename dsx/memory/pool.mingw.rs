//! A pool on Windows: a section of the paging file, reserved for its whole length and
//! committed page by page. Committing a page through one view commits it for every view.

use std::io::{Error, Result};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, DiscardVirtualMemory, MapViewOfFile, UnmapViewOfFile, VirtualAlloc,
    FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT, PAGE_READWRITE, SEC_RESERVE,
};

pub(crate) struct Section {
    section: HANDLE,
    view: *mut u8,
}

// SAFETY: the view is raw memory reached through pointers the callers answer for, and the
// handle is of a kernel object any thread may use.
unsafe impl Send for Section {}
// SAFETY: as above.
unsafe impl Sync for Section {}

impl Section {
    pub(crate) fn create(len: u64) -> Result<Self> {
        // No name that another program could open, and not inherited: a guest process is
        // given a handle of its own.
        // SAFETY: the call takes plain values; no attributes and no name are passed.
        let section = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE | SEC_RESERVE,
                (len >> 32) as u32,
                len as u32,
                std::ptr::null(),
            )
        };
        if section.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: the handle was made above and is owned by the result.
        unsafe { Self::open(section as usize, len) }
    }

    /// # Safety
    ///
    /// `handle` is this process's own handle of a section of at least `len` bytes. The result
    /// owns it.
    pub(crate) unsafe fn open(handle: usize, len: u64) -> Result<Self> {
        let section = handle as HANDLE;
        // SAFETY: `section` is a section handle by the caller's contract.
        let view = unsafe { MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, len as usize) };
        if view.Value.is_null() {
            let error = Error::last_os_error();
            // SAFETY: the handle is this function's to close on failure.
            unsafe { CloseHandle(section) };
            return Err(error);
        }
        Ok(Self {
            section,
            view: view.Value.cast(),
        })
    }

    pub(crate) fn handle(&self) -> usize {
        self.section as usize
    }

    pub(crate) fn base(&self) -> *mut u8 {
        self.view
    }

    pub(crate) fn commit(&self, at: u64, len: u64) -> Result<()> {
        // SAFETY: the range is inside the view, as `Pool` checked.
        let committed = unsafe {
            VirtualAlloc(
                self.view.add(at as usize).cast(),
                len as usize,
                MEM_COMMIT,
                PAGE_READWRITE,
            )
        };
        if committed.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

impl Section {
    pub(crate) fn discard(&self, at: u64, len: u64) -> Result<()> {
        // A view of a section cannot be decommitted, and resetting or offering it leaves both
        // its contents and its memory where they are. Discarding is what gives the memory back.
        // SAFETY: the range is inside the view and committed, as `Pool` and its caller answer
        // for; the call drops the pages' contents and nothing else.
        let error =
            unsafe { DiscardVirtualMemory(self.view.add(at as usize).cast(), len as usize) };
        if error != 0 {
            return Err(Error::from_raw_os_error(error as i32));
        }
        Ok(())
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        // SAFETY: the view and the handle are this value's own.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.cast(),
            });
            CloseHandle(self.section);
        }
    }
}
