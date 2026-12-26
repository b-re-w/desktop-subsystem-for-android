//! This process's standard input as a file of Windows.

use std::fs::File;
use std::mem::ManuallyDrop;
use std::os::windows::io::FromRawHandle;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};

/// Standard input, which stays open: it is the process's.
pub fn standard() -> ManuallyDrop<File> {
    // SAFETY: the handle is the process's for as long as it runs, and is not closed here. A
    // process without one has a value whose reads fail.
    ManuallyDrop::new(unsafe { File::from_raw_handle(GetStdHandle(STD_INPUT_HANDLE)) })
}
