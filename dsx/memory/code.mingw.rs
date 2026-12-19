//! The kernel's image file on Windows: a section of the file that may hold code, and a view of
//! all of it.

use std::fs::File;
use std::io::{Error, Result};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
    PAGE_EXECUTE_READ,
};

// The rights the file is opened with: a section of it may be shown as code.
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
// Others may read the file and delete or rename it, not write it.
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_DELETE: u32 = 4;

pub(crate) struct Code {
    // The file stays open as long as the section: a section of a file holds the file.
    _file: File,
    section: HANDLE,
    view: *mut u8,
    len: usize,
}

// SAFETY: the view is read-only memory, and the handle is of a kernel object any thread may use.
unsafe impl Send for Code {}
// SAFETY: as above.
unsafe impl Sync for Code {}

impl Code {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .access_mode(GENERIC_READ | GENERIC_EXECUTE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(path)?;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| Error::other("the file is larger than this process's addresses"))?;
        // No name another program could open, and not inherited. No length: the file's.
        // SAFETY: the file's handle is open for as long as the call; the rest are plain values.
        let section = unsafe {
            CreateFileMappingW(
                file.as_raw_handle().cast(),
                std::ptr::null(),
                PAGE_EXECUTE_READ,
                0,
                0,
                std::ptr::null(),
            )
        };
        if section.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: a view of the whole section, anywhere the host chooses.
        let view = unsafe { MapViewOfFile(section, FILE_MAP_READ, 0, 0, 0) };
        if view.Value.is_null() {
            let error = Error::last_os_error();
            // SAFETY: the handle was made above and nothing else has it.
            unsafe { CloseHandle(section) };
            return Err(error);
        }
        Ok(Self {
            _file: file,
            section,
            view: view.Value.cast(),
            len,
        })
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        // SAFETY: the view is the whole file, read-only, as long as this value; nobody may write
        // the file meanwhile.
        unsafe { std::slice::from_raw_parts(self.view, self.len) }
    }

    pub(crate) fn section(&self) -> HANDLE {
        self.section
    }

    /// This process's handle of the section, as [`crate::Change::MapFile`] names a file.
    pub(crate) fn handle(&self) -> u32 {
        // Only the low half of a handle means anything, in a program of either width.
        self.section as usize as u32
    }
}

impl Drop for Code {
    fn drop(&mut self) {
        // SAFETY: the view and the handle are this value's own; the pool that showed pieces of
        // the section took them away before (it borrows this value).
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.cast(),
            });
            CloseHandle(self.section);
        }
    }
}
