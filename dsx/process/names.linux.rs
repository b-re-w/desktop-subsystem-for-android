//! The pipes names and proxies go over on Linux: a pair of connected Unix sockets, one end the
//! kernel's process keeps and the other the guest process is given over its control's socket.

/// The host's resolver, which the guest's names are asked of.
pub(crate) use dsx_names::host::SystemResolver as Resolver;
use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// Both ends of a pipe that nobody else has. The kernel's end, the first, is read and written
/// while others are.
pub(crate) fn pair() -> Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for the two descriptors.
    let made = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
            0,
            ends.as_mut_ptr(),
        )
    };
    if made != 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    Ok(unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) })
}

/// The process's end of a pipe, by the descriptor of it that it was given.
///
/// # Safety
///
/// `handle` is this process's, open, and nobody else here has it.
pub(crate) unsafe fn open(handle: usize) -> File {
    // SAFETY: the caller's contract.
    unsafe { File::from_raw_fd(handle as RawFd) }
}

/// The descriptor's number, for who gives it to another process.
pub(crate) fn value(handle: &OwnedFd) -> usize {
    handle.as_raw_fd() as usize
}
