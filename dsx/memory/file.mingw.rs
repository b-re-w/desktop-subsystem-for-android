//! A file as memory on Windows: a section of the file, and views of it.

use super::SHOWN;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, VirtualQuery, VirtualUnlock, FILE_MAP_READ,
    FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READONLY,
    PAGE_READWRITE,
};

pub(crate) struct Section(HANDLE);

// SAFETY: the handle is of a kernel object any thread may use.
unsafe impl Send for Section {}
// SAFETY: as above.
unsafe impl Sync for Section {}

impl Section {
    pub(crate) fn of(file: &File, write: bool) -> Result<Self> {
        let access = if write { PAGE_READWRITE } else { PAGE_READONLY };
        // No name that another program could open, and not inherited. No length: the file's.
        // SAFETY: the file's handle is open for as long as the call; the rest are plain values.
        let section = unsafe {
            CreateFileMappingW(
                file.as_raw_handle().cast(),
                std::ptr::null(),
                access,
                0,
                0,
                std::ptr::null(),
            )
        };
        if section.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(Self(section))
    }

    pub(crate) fn handle(&self) -> u32 {
        // Only the low half of a handle means anything, in a program of either width.
        self.0 as usize as u32
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's own.
        unsafe { CloseHandle(self.0) };
    }
}

pub(crate) struct View {
    base: *mut u8,
    len: u64,
}

// SAFETY: the view is raw memory reached through pointers the callers answer for.
unsafe impl Send for View {}
// SAFETY: as above.
unsafe impl Sync for View {}

impl View {
    pub(crate) fn of(file: u32, at: u64, write: bool) -> Result<Self> {
        let access = if write {
            FILE_MAP_READ | FILE_MAP_WRITE
        } else {
            FILE_MAP_READ
        };
        let map = |len: usize| {
            // SAFETY: a new view anywhere the system chooses. A value that is no handle of a
            // section makes the call fail.
            let view = unsafe {
                MapViewOfFile(
                    file as usize as HANDLE,
                    access,
                    (at >> 32) as u32,
                    at as u32,
                    len,
                )
            };
            (!view.Value.is_null())
                .then_some(view)
                .ok_or_else(Error::last_os_error)
        };
        let view = match map(SHOWN as usize) {
            // The host gives this error when the file ends inside the view. 0 bytes asks for
            // what there is up to the end.
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => map(0)?,
            view => {
                return Ok(Self {
                    base: view?.Value.cast(),
                    len: SHOWN,
                })
            }
        };
        let mut made = Self {
            base: view.Value.cast(),
            len: 0,
        };
        // SAFETY: the structure is plain data, and zero is a valid value of it.
        let mut about: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the call writes at most the size it is given to `about`.
        let asked = unsafe {
            VirtualQuery(
                view.Value,
                &mut about,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if asked == 0 {
            return Err(Error::last_os_error());
        }
        made.len = about.RegionSize as u64;
        if made.len > SHOWN {
            // The whole rest of a file that has more than a view was refused for another
            // reason than its end.
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "the host does not give the file for this use",
            ));
        }
        Ok(made)
    }

    pub(crate) fn base(&self) -> *mut u8 {
        self.base
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// Has this process hold none of the view's pages, which stay shown.
    pub(crate) fn rest(&self) {
        // Unlocking pages that are not locked takes them out of the process's working set. The
        // call then says they were not locked, which is no failure here.
        // SAFETY: the range is this value's view, whose pages keep their contents.
        unsafe { VirtualUnlock(self.base.cast(), self.len as usize) };
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: the view is this value's own.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.base.cast(),
            })
        };
    }
}
