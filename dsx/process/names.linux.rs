//! The pipes names and proxies go over on Linux: a pair of connected Unix sockets, one end the
//! kernel's process keeps and the other the process that answers is given (`answers.linux.rs`).

/// The host's resolver, which the guest's names are asked of.
pub(crate) use dsx_names::host::SystemResolver as Resolver;
use std::io::{Error, Result};
use std::os::fd::{FromRawFd, OwnedFd};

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
