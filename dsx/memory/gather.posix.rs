//! A file of the host's own shown in one mapping, on every host whose files are descriptors: the
//! pieces the kernel's pool lent, which are one after another in a file (`Pool::lend`).

use super::host::View;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, BorrowedFd};

/// The first `len` bytes of `file`, shared, for reading alone or for writing too.
pub(super) fn of_file(file: BorrowedFd<'_>, len: usize, write: bool) -> Result<View> {
    let access = match write {
        true => libc::PROT_READ | libc::PROT_WRITE,
        false => libc::PROT_READ,
    };
    // SAFETY: a new mapping anywhere the host chooses; the descriptor is open while this runs,
    // and the mapping keeps the file after it is closed.
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            access,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return Err(Error::last_os_error());
    }
    Ok(View {
        base: base.cast(),
        len,
    })
}
