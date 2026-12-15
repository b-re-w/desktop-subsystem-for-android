//! The host's file calls behind [`super::Folders`], on Windows.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Error, Result};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{
    ERROR_LOCK_VIOLATION, ERROR_NO_MORE_FILES, ERROR_SHARING_VIOLATION, FILETIME, GENERIC_READ,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, GetDiskFreeSpaceExW,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_BOTH_DIR_INFO,
    FILE_NAME_OPENED, FILE_READ_ATTRIBUTES, VOLUME_NAME_NT,
};

use super::{About, Errno, FILE, FOLDER};
use crate::file_share::ninep::errno;
pub(super) use crate::safe_paths::is_below;

/// What a file is opened for.
#[derive(Clone, Copy)]
pub(super) enum For {
    Looking,
    Reading,
}

pub(super) fn open(path: &Path, purpose: For) -> Result<File> {
    OpenOptions::new()
        .access_mode(match purpose {
            For::Looking => FILE_READ_ATTRIBUTES,
            For::Reading => GENERIC_READ,
        })
        // Without it the host opens no folder.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// Where the host says the file is, with every link on the way followed. The form is only for
/// comparing: the volume goes by its device, and names as they were opened, since a program in
/// a container may not ask for either the drive's letter or the names of folders above its own.
pub(super) fn real_path(file: &File) -> Result<PathBuf> {
    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: an open handle, and a buffer of the length given.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_OPENED | VOLUME_NAME_NT,
            )
        } as usize;
        if length == 0 {
            return Err(Error::last_os_error());
        }
        if length < buffer.len() {
            return Ok(OsString::from_wide(&buffer[..length]).into());
        }
        buffer.resize(length + 1, 0);
    }
}

pub(super) fn about(file: &File) -> Result<About> {
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: an open handle and a structure the call fills.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(Error::last_os_error());
    }
    let is = |attribute: u32| info.dwFileAttributes & attribute != 0;
    let folder = is(FILE_ATTRIBUTE_DIRECTORY);
    Ok(About {
        id: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        born: nanoseconds(info.ftCreationTime),
        read: nanoseconds(info.ftLastAccessTime),
        changed: nanoseconds(info.ftLastWriteTime),
        size: u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow),
        kind: if folder { FOLDER } else { FILE },
        links: info.nNumberOfLinks,
        // On a folder the attribute says something else: that the shell shows it its own way.
        read_only: (!folder && is(FILE_ATTRIBUTE_READONLY)).into(),
        unused: 0,
    })
}

/// The host counts 100 ns steps from 1601.
fn nanoseconds(time: FILETIME) -> i64 {
    const FROM_1601_TO_1970: i64 = 116_444_736_000_000_000;
    let steps = i64::from(time.dwHighDateTime) << 32 | i64::from(time.dwLowDateTime);
    (steps - FROM_1601_TO_1970).saturating_mul(100)
}

pub(super) fn read_at(file: &File, at: u64, into: &mut [u8]) -> Result<usize> {
    file.seek_read(into, at)
}

/// A name in a folder, with its id and kind when the host said them with the name.
pub(super) struct Found {
    pub(super) name: OsString,
    pub(super) is: Option<(u64, u32)>,
}

pub(super) fn names(folder: &File, _path: &Path) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    // Of 8 byte words, since the structures the host writes begin at multiples of 8.
    let mut buffer = vec![0u64; 8 << 10];
    let mut class = FileIdBothDirectoryRestartInfo;
    loop {
        // SAFETY: an open handle, and a buffer of the length given.
        let more = unsafe {
            GetFileInformationByHandleEx(
                folder.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
            )
        };
        if more == 0 {
            let why = Error::last_os_error();
            return match why.raw_os_error() {
                Some(code) if code == ERROR_NO_MORE_FILES as i32 => Ok(found),
                _ => Err(why),
            };
        }
        class = FileIdBothDirectoryInfo;
        let mut at = buffer.as_ptr().cast::<u8>();
        loop {
            let info = at.cast::<FILE_ID_BOTH_DIR_INFO>();
            // SAFETY: the host wrote such a structure here, with the name after it, and says
            // in it how far the next one is.
            let (next, attributes, id, name) = unsafe {
                (
                    (*info).NextEntryOffset,
                    (*info).FileAttributes,
                    (*info).FileId as u64,
                    std::slice::from_raw_parts(
                        std::ptr::addr_of!((*info).FileName).cast::<u16>(),
                        (*info).FileNameLength as usize / 2,
                    ),
                )
            };
            let kind = if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                FOLDER
            } else {
                FILE
            };
            found.push(Found {
                name: OsString::from_wide(name),
                is: (attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0).then_some((id, kind)),
            });
            if next == 0 {
                break;
            }
            // SAFETY: as above.
            at = unsafe { at.add(next as usize) };
        }
    }
}

pub(super) fn space(path: &Path) -> Result<(u64, u64)> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut free, mut total) = (0, 0);
    // SAFETY: a path that ends in zero, and two numbers the call fills.
    let done =
        unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    if done == 0 {
        return Err(Error::last_os_error());
    }
    Ok((total, free))
}

pub(super) fn number_of(why: &Error) -> Option<Errno> {
    match why.raw_os_error()? as u32 {
        ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION => Some(errno::EBUSY),
        _ => None,
    }
}
