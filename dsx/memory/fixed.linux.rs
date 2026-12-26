//! Files in memory that this process shares with a guest process, whose length nobody changes.
//!
//! A guest process has a descriptor of its own of each file it shares with the kernel's process,
//! and nothing tells the two processes' rights to the file apart: whoever may write it may also
//! cut it short. A process that touches a page past the end of a file it has mapped is ended by
//! the host, so a guest process could end the kernel's, and every guest process with it. The host
//! keeps a file's length for good once it is sealed, whoever asks for another.

use std::ffi::CStr;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// A new file of `len` bytes of zeros that exists only in memory, and is `len` bytes for as long
/// as anything holds it. It has no name in any file system (`name` is for whoever looks at the
/// process), and is closed in a program this process starts. With `run`, a mapping of it may hold
/// code.
pub fn fixed_file(name: &CStr, len: u64, run: bool) -> Result<OwnedFd> {
    let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
    // That it may hold code is said outright where the host knows the flag. A host from before the
    // flag refuses it and allows code anyway.
    let said = if run { flags | libc::MFD_EXEC } else { flags };
    // SAFETY: the name is a string that ends in a zero byte; the flags are plain values.
    let mut file = unsafe { libc::memfd_create(name.as_ptr(), said) };
    if file < 0 && said != flags && Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
        // SAFETY: as above.
        file = unsafe { libc::memfd_create(name.as_ptr(), flags) };
    }
    if file < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    let file = unsafe { OwnedFd::from_raw_fd(file) };
    let len = libc::off_t::try_from(len).map_err(|_| ErrorKind::InvalidInput)?;
    // The last seal keeps the others as they are.
    let seals = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
    // SAFETY: the descriptor is open; the calls take plain values.
    unsafe {
        if libc::ftruncate(file.as_raw_fd(), len) != 0
            || libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) != 0
        {
            return Err(Error::last_os_error());
        }
    }
    Ok(file)
}
