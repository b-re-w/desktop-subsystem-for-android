//! The file of the last lines, whose folder only the service writes in: the kernel's process is
//! given a section of the open file, and opens nothing.

use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result};
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, HANDLE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::{ON_INPUT, SIZE};
use crate::contain::Contained;

/// A section of `file`, which is the caller's to close.
pub(super) fn section(file: &File) -> Result<HANDLE> {
    // SAFETY: the file is open, and the section has no name.
    let section = unsafe {
        CreateFileMappingW(
            file.as_raw_handle() as HANDLE,
            null(),
            PAGE_READWRITE,
            0,
            SIZE as u32,
            null(),
        )
    };
    match section.is_null() {
        true => Err(Error::last_os_error()),
        false => Ok(section),
    }
}

/// The number `kernel` has a section of `file` by, with the right to map it and no other.
pub(super) fn open_for(file: &File, kernel: &Contained) -> Result<u64> {
    let own = section(file)?;
    let mut given = null_mut();
    // SAFETY: both processes are open, and the section is this function's own to close.
    let done = unsafe {
        let done = DuplicateHandle(
            GetCurrentProcess(),
            own,
            kernel.0.handle(),
            &mut given,
            FILE_MAP_READ | FILE_MAP_WRITE,
            0,
            0,
        );
        let error = Error::last_os_error();
        CloseHandle(own);
        match done {
            0 => Err(error),
            _ => Ok(()),
        }
    };
    done.map(|()| given as usize as u64)
}

pub(super) fn map(named: &str, mut input: impl Read) -> Result<u64> {
    if named != ON_INPUT {
        return Err(ErrorKind::Unsupported.into());
    }
    let mut number = [0; 8];
    input.read_exact(&mut number)?;
    let section = u64::from_ne_bytes(number) as usize as HANDLE;
    // SAFETY: the starter gave this process the section by that number, and it is closed once.
    // The mapping stays for the process's life.
    unsafe {
        let view = MapViewOfFile(section, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SIZE);
        let error = Error::last_os_error();
        CloseHandle(section);
        match view.Value.is_null() {
            true => Err(error),
            false => Ok(view.Value as u64),
        }
    }
}
