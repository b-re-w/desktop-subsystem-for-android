//! The holes of an open file of a host with POSIX calls: what of it has no room on the disk.

use std::fs::File;
use std::io::{Error, Result};
use std::ops::Range;
use std::os::fd::AsRawFd;

/// The first hole in `range`, which is within the file. A host may say that room which was kept and
/// never written is one.
pub(in super::super) fn hole(file: &File, range: Range<u64>) -> Result<Option<Range<u64>>> {
    let end =
        libc::off_t::try_from(range.end).map_err(|_| Error::from_raw_os_error(libc::EFBIG))?;
    let find = |from: libc::off_t, what| {
        // SAFETY: an open file, which is read and written at places given with each call.
        let found = unsafe { libc::lseek(file.as_raw_fd(), from, what) };
        if found >= 0 {
            return Ok(found.min(end));
        }
        match Error::last_os_error() {
            // Nothing of the kind from there on.
            why if why.raw_os_error() == Some(libc::ENXIO) => Ok(end),
            why => Err(why),
        }
    };
    if range.is_empty() {
        return Ok(None);
    }
    let from = find(range.start as libc::off_t, libc::SEEK_HOLE)?;
    if from >= end {
        return Ok(None);
    }
    let past = find(from, libc::SEEK_DATA)?;
    Ok(Some(from as u64..past as u64))
}
