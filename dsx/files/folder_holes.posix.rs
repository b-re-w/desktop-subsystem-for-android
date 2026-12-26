//! The holes of an open file of a host with POSIX calls: what of it has no room on the disk.

use std::fs::File;
use std::io::{Error, Result};
use std::ops::Range;
use std::os::fd::AsRawFd;

/// What is known of the room an open file has: nothing, since a host with these calls keeps each part's
/// room on its own.
#[derive(Default)]
pub(in super::super) struct Holes;

impl Holes {
    pub(in super::super) fn of(_own: bool, _direct: bool) -> Self {
        Self
    }

    pub(in super::super) fn keeps(&self, _end: u64) {}

    pub(in super::super) fn resized(&self, _before: u64, _size: u64) {}
}

/// The first hole in `range`, which is within the file. Room that was kept and never written is none.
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
    let mut at = range.start;
    while at < range.end {
        let from = find(at as libc::off_t, libc::SEEK_HOLE)?;
        if from >= end {
            break;
        }
        let hole = from as u64..find(from, libc::SEEK_DATA)? as u64;
        match kept(file, &hole) {
            None => return Ok(Some(hole)),
            Some(kept) if kept.start > hole.start => return Ok(Some(hole.start..kept.start)),
            Some(kept) => at = kept.end,
        }
    }
    Ok(None)
}

/// The first part of `hole` that the disk has room for. Linux calls a hole also what was kept and
/// never written. A file system that says nothing of its room keeps the hole as it is.
#[cfg(target_os = "linux")]
fn kept(file: &File, hole: &Range<u64>) -> Option<Range<u64>> {
    /// `struct fiemap` with room for one `struct fiemap_extent`.
    #[repr(C)]
    #[derive(Default)]
    struct Asks {
        start: u64,
        length: u64,
        flags: u32,
        /// How many the host wrote.
        mapped: u32,
        /// How many there is room for.
        count: u32,
        _reserved: u32,
        begins: u64,
        _on_disk: u64,
        lasts: u64,
        _of_extent: [u64; 2],
        _extent_flags: u32,
        _of_extent_too: [u32; 3],
    }
    /// `_IOWR('f', 11, struct fiemap)`.
    const FS_IOC_FIEMAP: u32 = 0xc020_660b;
    let mut asks = Asks {
        start: hole.start,
        length: hole.end - hole.start,
        count: 1,
        ..Asks::default()
    };
    // SAFETY: an open file, and what the call reads and writes: one extent at most.
    let said = unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP as _, &mut asks) };
    if said != 0 || asks.mapped == 0 {
        return None;
    }
    let from = asks.begins.max(hole.start);
    let past = asks.begins.saturating_add(asks.lasts).min(hole.end);
    (from < past).then_some(from..past)
}

/// macOS gives what a program keeps within a file zeros, so it is no hole there.
#[cfg(target_os = "macos")]
fn kept(_: &File, _: &Range<u64>) -> Option<Range<u64>> {
    None
}
