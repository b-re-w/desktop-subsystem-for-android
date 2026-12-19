/// The host's resolver, which the guest's names are asked of.
pub(crate) use dsx_names::host::WindowsResolver as Resolver;
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
};

/// What the host keeps of a pipe's bytes: most questions and answers are smaller.
const KEPT: u32 = 4096;

/// Both ends of a pipe that nobody else has. The kernel's end, the first, is read and written
/// while others are.
pub(crate) fn pair() -> Result<(OwnedHandle, OwnedHandle)> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    // A program in a container may have pipes at such a place only.
    let name = format!(
        r"\\.\pipe\LOCAL\dsx-names-{}-{:016x}",
        std::process::id(),
        RandomState::new().hash_one(MADE.fetch_add(1, Ordering::Relaxed))
    );
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the name ends with a zero, and whoever gets a handle owns it. The pipe is this
    // call's alone: it fails when there is one of that name, and it takes one other end.
    unsafe {
        let ours = made(CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            KEPT,
            KEPT,
            0,
            std::ptr::null(),
        ))?;
        let theirs = made(CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
            std::ptr::null_mut(),
        ))?;
        Ok((ours, theirs))
    }
}

/// # Safety
///
/// `handle` is what the host just gave, the caller's own if it is one.
unsafe fn made(handle: RawHandle) -> Result<OwnedHandle> {
    if handle == INVALID_HANDLE_VALUE {
        return Err(Error::last_os_error());
    }
    // SAFETY: the caller's contract.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The process's end of a pipe, by the handle of it that it was given.
///
/// # Safety
///
/// `handle` is this process's, open, and nobody else here has it.
pub(crate) unsafe fn open(handle: usize) -> File {
    // SAFETY: the caller's contract.
    unsafe { File::from_raw_handle(handle as RawHandle) }
}

/// The handle's value, for who gives it to another process.
pub(crate) fn value(handle: &OwnedHandle) -> usize {
    handle.as_raw_handle() as usize
}
