//! A file as memory on Linux: a descriptor of the file, whose pages are mapped at the guest's
//! addresses straight from it ([`crate::Shows::File`]).

use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub(crate) struct Section(OwnedFd);

impl Section {
    pub(crate) fn of(file: &File, _write: bool) -> Result<Self> {
        // A descriptor of its own, closed in a program this process starts: a guest process is
        // given one of its own.
        // SAFETY: the call reads the descriptor, which is open for as long as `file`.
        let copy = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if copy < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: the descriptor was made above and is this value's own.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(copy) }))
    }

    pub(crate) fn handle(&self) -> u32 {
        self.0.as_raw_fd() as u32
    }
}
