//! The file of the last lines, opened by its name: the container lets the kernel's process into it.

use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result};
use std::os::fd::AsRawFd;

use super::SIZE;

pub(super) fn map(named: &str, _input: impl Read) -> Result<u64> {
    let file = File::options().read(true).write(true).open(named)?;
    // A touch past the file's end would end the process.
    if file.metadata()?.len() < SIZE as u64 {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    // SAFETY: a new mapping of an open file, which stays for the process's life.
    let at = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            SIZE,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    match at {
        libc::MAP_FAILED => Err(Error::last_os_error()),
        at => Ok(at as u64),
    }
}
