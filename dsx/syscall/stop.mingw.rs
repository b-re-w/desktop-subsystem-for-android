//! A line of stops on Windows: a section of the paging file that both processes map, and one
//! auto-reset event that wakes the process's side.

use super::Marks;
use std::io::{Error, Result};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForSingleObject, INFINITE,
};

const LEN: usize = 4096;
const _: () = assert!(std::mem::size_of::<Marks>() <= LEN);

pub(crate) struct Shared {
    section: HANDLE,
    view: *mut Marks,
    asked: HANDLE,
}

// SAFETY: the view is only reached through `Marks`'s atomics, and the handles are of kernel
// objects any thread may use.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        // No names that another program could open, and not inherited: the other process is
        // given handles of its own.
        // SAFETY: the calls take plain values; no attributes and no names are passed.
        let handles = unsafe {
            [
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    0,
                    LEN as u32,
                    std::ptr::null(),
                ),
                CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()),
            ]
        };
        if handles.iter().any(|handle| handle.is_null()) {
            let error = Error::last_os_error();
            for handle in handles {
                if !handle.is_null() {
                    // SAFETY: a handle this function made and nothing else holds.
                    unsafe { CloseHandle(handle) };
                }
            }
            return Err(error);
        }
        // SAFETY: the two handles were made above and are owned by the result.
        unsafe { Self::open(handles.map(|handle| handle as usize)) }
    }

    /// # Safety
    ///
    /// The handles are this process's own: a section of at least `LEN` bytes and an event, in
    /// the order [`Shared::handles`] gives. The result owns them.
    pub(crate) unsafe fn open(handles: [usize; 2]) -> Result<Self> {
        let [section, asked] = handles.map(|handle| handle as HANDLE);
        // SAFETY: `section` is a section handle by the caller's contract.
        let view = unsafe { MapViewOfFile(section, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, LEN) };
        if view.Value.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(Self {
            section,
            view: view.Value.cast(),
            asked,
        })
    }

    /// The section, which each side reads and writes, and the event the process sleeps on.
    pub(crate) fn handles(&self) -> [usize; 2] {
        [self.section, self.asked].map(|handle| handle as usize)
    }

    pub(crate) fn marks(&self) -> &Marks {
        // SAFETY: the view is mapped, page aligned and `LEN` bytes long for as long as `self`
        // lives, and every field of `Marks` is an atomic, valid for any bytes.
        unsafe { &*self.view }
    }

    pub(crate) fn wake(&self) {
        // SAFETY: the event is open for as long as `self` lives.
        unsafe { SetEvent(self.asked) };
    }

    pub(crate) fn sleep(&self) {
        // SAFETY: the event is open for as long as `self` lives.
        unsafe { WaitForSingleObject(self.asked, INFINITE) };
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: the view and the handles are this value's own.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.cast(),
            });
            CloseHandle(self.section);
            CloseHandle(self.asked);
        }
    }
}
