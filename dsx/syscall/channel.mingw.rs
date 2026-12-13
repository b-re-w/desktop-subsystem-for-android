//! A channel's shared memory and its two wake-ups on Windows: a section of the paging file
//! that both processes map, and one auto-reset event for each side that can sleep.

use super::{Side, Slot};
use std::io::{Error, Result};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForSingleObject, INFINITE,
};

const LEN: usize = 4096;
const _: () = assert!(std::mem::size_of::<Slot>() <= LEN);

pub(crate) struct Shared {
    section: HANDLE,
    view: *mut Slot,
    kernel: HANDLE,
    caller: HANDLE,
}

// SAFETY: the view is only reached through `Slot`'s atomics, and the handles are of kernel
// objects any thread may use.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        // A process this one starts inherits the handles, so no name is needed that another
        // program could open.
        let inherited = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        // SAFETY: the attributes live across the calls, and no name is passed.
        let handles = unsafe {
            [
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    &inherited,
                    PAGE_READWRITE,
                    0,
                    LEN as u32,
                    std::ptr::null(),
                ),
                CreateEventW(&inherited, 0, 0, std::ptr::null()),
                CreateEventW(&inherited, 0, 0, std::ptr::null()),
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
        // SAFETY: the three handles were made above and are owned by the result.
        unsafe { Self::open(handles.map(|handle| handle as usize)) }
    }

    /// # Safety
    ///
    /// The handles are this process's own: a section of at least `LEN` bytes and two events,
    /// in the order [`Shared::handles`] gives. The result owns them.
    pub(crate) unsafe fn open(handles: [usize; 3]) -> Result<Self> {
        let [section, kernel, caller] = handles.map(|handle| handle as HANDLE);
        // SAFETY: `section` is a section handle by the caller's contract.
        let view = unsafe { MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, LEN) };
        if view.Value.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(Self {
            section,
            view: view.Value.cast(),
            kernel,
            caller,
        })
    }

    pub(crate) fn handles(&self) -> [usize; 3] {
        [self.section, self.kernel, self.caller].map(|handle| handle as usize)
    }

    pub(crate) fn slot(&self) -> &Slot {
        // SAFETY: the view is mapped, page aligned and `LEN` bytes long for as long as `self`
        // lives, and every field of `Slot` is an atomic, valid for any bytes.
        unsafe { &*self.view }
    }

    fn event(&self, side: Side) -> HANDLE {
        match side {
            Side::Kernel => self.kernel,
            Side::Caller => self.caller,
        }
    }

    pub(crate) fn wake(&self, side: Side) {
        // SAFETY: the event is open for as long as `self` lives.
        unsafe { SetEvent(self.event(side)) };
    }

    pub(crate) fn sleep(&self, side: Side) {
        // SAFETY: the event is open for as long as `self` lives.
        unsafe { WaitForSingleObject(self.event(side), INFINITE) };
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
            CloseHandle(self.kernel);
            CloseHandle(self.caller);
        }
    }
}
