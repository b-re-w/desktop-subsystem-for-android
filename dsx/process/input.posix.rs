//! This process's standard input as a file of Linux or macOS.

use std::fs::File;
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;

/// Standard input, which stays open: it is the process's.
pub fn standard() -> ManuallyDrop<File> {
    // SAFETY: the descriptor is the process's for as long as it runs, and is not closed here.
    ManuallyDrop::new(unsafe { File::from_raw_fd(libc::STDIN_FILENO) })
}
