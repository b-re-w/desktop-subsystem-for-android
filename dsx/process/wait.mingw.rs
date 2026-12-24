//! Waiting for a child process on Windows.

use std::os::windows::io::AsRawHandle;
use std::process::Child;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};

/// What names `child` for [`until_ended`], for as long as `child` lives.
pub(super) fn running(child: &Child) -> usize {
    child.as_raw_handle() as usize
}

/// Returns once the process that [`running`] named has ended.
pub(super) fn until_ended(child: usize) {
    // SAFETY: the caller keeps the process's handle open.
    unsafe { WaitForSingleObject(child as HANDLE, INFINITE) };
}
