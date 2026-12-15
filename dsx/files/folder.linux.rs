//! The host's file calls behind [`super::Folders`], on Linux.

use std::ffi::{CString, OsString};
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirEntryExt, FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::{About, Errno, FILE, FOLDER};

/// What a file is opened for.
#[derive(Clone, Copy)]
pub(super) enum For {
    Looking,
    Reading,
}

pub(super) fn open(path: &Path, purpose: For) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(match purpose {
            For::Looking => libc::O_PATH,
            // A pipe would otherwise wait for its other end; `about` then refuses it.
            For::Reading => libc::O_NONBLOCK,
        })
        .open(path)
}

/// Where the host says the file is, with every link on the way followed.
pub(super) fn real_path(file: &File) -> Result<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

pub(super) fn is_below(inner: &Path, root: &Path) -> bool {
    inner.starts_with(root)
}

pub(super) fn about(file: &File) -> Result<About> {
    let about = file.metadata()?;
    let kind = if about.is_dir() {
        FOLDER
    } else if about.is_file() {
        FILE
    } else {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "only files and folders are shown to the guest",
        ));
    };
    let born = about
        .created()
        .ok()
        .and_then(|born| born.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos() as i64);
    let nanoseconds = |seconds: i64, rest: i64| seconds.saturating_mul(1_000_000_000) + rest;
    Ok(About {
        id: about.ino(),
        born,
        read: nanoseconds(about.atime(), about.atime_nsec()),
        changed: nanoseconds(about.mtime(), about.mtime_nsec()),
        size: about.size(),
        kind,
        links: about.nlink() as u32,
        read_only: (about.mode() & 0o222 == 0).into(),
        unused: 0,
    })
}

pub(super) fn read_at(file: &File, at: u64, into: &mut [u8]) -> Result<usize> {
    file.read_at(into, at)
}

/// A name in a folder, with its id and kind when the host said them with the name.
pub(super) struct Found {
    pub(super) name: OsString,
    pub(super) is: Option<(u64, u32)>,
}

pub(super) fn names(_folder: &File, path: &Path) -> Result<Vec<Found>> {
    std::fs::read_dir(path)?
        .map(|entry| {
            let entry = entry?;
            let kind = entry.file_type()?;
            Ok(Found {
                name: entry.file_name(),
                is: if kind.is_dir() {
                    Some((entry.ino(), FOLDER))
                } else if kind.is_file() {
                    Some((entry.ino(), FILE))
                } else {
                    None
                },
            })
        })
        .collect()
}

pub(super) fn space(path: &Path) -> Result<(u64, u64)> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut space: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a path that ends in zero, and a structure the call fills.
    if unsafe { libc::statvfs(path.as_ptr(), &mut space) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok((
        space.f_blocks * space.f_frsize,
        space.f_bavail * space.f_frsize,
    ))
}

/// The host's error numbers are the guest's.
pub(super) fn number_of(why: &Error) -> Option<Errno> {
    why.raw_os_error().map(|number| number as Errno)
}
