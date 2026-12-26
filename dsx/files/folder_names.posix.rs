//! The names in an open folder of a host with POSIX calls, read through the open folder itself: a
//! process in a container may read one it was given, and not open it again by its path.

use std::ffi::{CStr, OsString};
use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;

use super::super::{FILE, FOLDER};

/// Where the host's last error number is.
fn errno() -> *mut libc::c_int {
    // SAFETY: it takes nothing, and gives the place of this thread's number.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::__errno_location()
    }
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    unsafe {
        libc::__error()
    }
}

/// A name in a folder, with its id and kind when the host said them with the name.
pub(in super::super) struct Found {
    pub(in super::super) name: OsString,
    pub(in super::super) is: Option<(u64, u32)>,
}

pub(in super::super) fn names(folder: &File) -> Result<Vec<Found>> {
    // Read through the open folder, not the path it had: that may be another folder's by now.
    // SAFETY: an open file; the copy is the directory stream's own, closed with it.
    let copy = unsafe { libc::dup(folder.as_raw_fd()) };
    if copy < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: a descriptor the call takes over on success.
    let stream = unsafe { libc::fdopendir(copy) };
    if stream.is_null() {
        let why = Error::last_os_error();
        // SAFETY: the descriptor was not taken over.
        unsafe { libc::close(copy) };
        return Err(why);
    }
    // SAFETY: a stream that is open; it is read from its start.
    unsafe { libc::rewinddir(stream) };
    let mut found = Vec::new();
    loop {
        // SAFETY: errno is set to 0 so the end is told from an error.
        unsafe { *errno() = 0 };
        // SAFETY: an open stream; the entry is read before the next call.
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let why = Error::last_os_error();
            // SAFETY: the stream is open and not used again.
            unsafe { libc::closedir(stream) };
            return match why.raw_os_error() {
                Some(0) | None => Ok(found),
                Some(_) => Err(why),
            };
        }
        // SAFETY: the entry is valid, and its name ends in zero.
        let (name, kind, id) = unsafe {
            let entry = &*entry;
            (
                CStr::from_ptr(entry.d_name.as_ptr()).to_bytes().to_vec(),
                entry.d_type,
                entry.d_ino,
            )
        };
        if name == b"." || name == b".." {
            continue;
        }
        found.push(Found {
            name: OsString::from_vec(name),
            is: match kind {
                libc::DT_DIR => Some((id, FOLDER)),
                libc::DT_REG => Some((id, FILE)),
                _ => None,
            },
        });
    }
}
