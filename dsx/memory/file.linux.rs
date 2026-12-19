//! A file as memory on Linux: a descriptor of the file, whose pages are mapped at the guest's
//! addresses straight from it.

use crate::{Access, PAGE};
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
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

/// What the guest's code may do with a page, as the host's mappings say it.
pub(crate) fn protection(access: Access) -> libc::c_int {
    (if access.read { libc::PROT_READ } else { 0 })
        | (if access.write { libc::PROT_WRITE } else { 0 })
        | (if access.execute { libc::PROT_EXEC } else { 0 })
}

/// Maps the `len` bytes of the file `file` (this process's descriptor of it) from byte `at` at
/// `guest`, in place of what is there, as `access` says. They are the host's cache of the file:
/// a write the guest's code makes is the file's. Refused when the pages go past the file's end.
///
/// # Safety
///
/// The `len` bytes at `guest` are the caller's to replace.
pub(crate) unsafe fn map_at(
    file: u32,
    at: u64,
    guest: u64,
    len: u64,
    access: Access,
) -> Result<()> {
    let file = file as libc::c_int;
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut about: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: the call writes at most the structure to `about`; a value that is no descriptor
    // of this process makes it fail.
    if unsafe { libc::fstat(file, &mut about) } != 0 {
        return Err(Error::last_os_error());
    }
    let pages = (about.st_size as u64).div_ceil(PAGE) * PAGE;
    if at.checked_add(len).is_none_or(|end| end > pages) {
        // The pages are past the end of the file. No message: a guest process maps from a signal
        // handler, which takes nothing from the program's allocator.
        return Err(ErrorKind::UnexpectedEof.into());
    }
    // SAFETY: the caller's contract.
    unsafe { crate::own::map_fixed(guest, len, protection(access), libc::MAP_SHARED, file, at) }
}
