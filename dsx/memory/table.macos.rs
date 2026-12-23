//! A table on macOS: private memory, which the host gives a page of as it is first touched.

use std::io::{Error, Result};

pub(super) fn page() -> usize {
    // SAFETY: the call only answers a number.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

/// # Safety
///
/// The `len` bytes at `at`, when it is not null, are the caller's to replace.
unsafe fn map(at: *mut u8, len: usize) -> Result<*mut u8> {
    let fixed = if at.is_null() { 0 } else { libc::MAP_FIXED };
    // SAFETY: the caller's contract, or a new range anywhere the system chooses.
    let base = unsafe {
        libc::mmap(
            at.cast(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE | fixed,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return Err(Error::last_os_error());
    }
    Ok(base.cast())
}

pub(super) fn reserve(len: usize) -> Result<*mut u8> {
    // SAFETY: nothing is replaced.
    unsafe { map(std::ptr::null_mut(), len) }
}

/// # Safety
///
/// The range is inside a reserved one.
pub(super) unsafe fn have(_at: *mut u8, _len: usize) -> Result<()> {
    Ok(())
}

/// # Safety
///
/// The range is inside a reserved one, and nobody touches it.
pub(super) unsafe fn let_go(at: *mut u8, len: usize) -> Result<()> {
    // Advice may leave what was there, which would not read as zeros: a new mapping does.
    // SAFETY: the caller's contract.
    unsafe { map(at, len) }.map(|_| ())
}

/// # Safety
///
/// `base` is a whole reserved range of `len` bytes, which nobody has any more.
pub(super) unsafe fn release(base: *mut u8, len: usize) {
    // SAFETY: the caller's contract.
    unsafe { libc::munmap(base.cast(), len) };
}
