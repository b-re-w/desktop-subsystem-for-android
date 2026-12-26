//! A table on Windows: addresses reserved whole, committed by the part.

use std::io::{Error, Result};
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};

pub(super) fn page() -> usize {
    crate::PAGE as usize
}

pub(super) fn reserve(len: usize) -> Result<*mut u8> {
    // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
    let base = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE, PAGE_READWRITE) };
    if base.is_null() {
        return Err(Error::last_os_error());
    }
    Ok(base.cast())
}

/// # Safety
///
/// The range is inside a reserved one.
pub(super) unsafe fn have(at: *mut u8, len: usize) -> Result<()> {
    // SAFETY: the caller's contract. Pages that are committed already keep their contents.
    if unsafe { VirtualAlloc(at.cast(), len, MEM_COMMIT, PAGE_READWRITE) }.is_null() {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// # Safety
///
/// The range is inside a reserved one, and nobody touches it.
pub(super) unsafe fn let_go(at: *mut u8, len: usize) -> Result<()> {
    // SAFETY: the caller's contract.
    if unsafe { VirtualFree(at.cast(), len, MEM_DECOMMIT) } == 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// # Safety
///
/// `base` is a whole reserved range, which nobody has any more.
pub(super) unsafe fn release(base: *mut u8, _len: usize) {
    // SAFETY: the caller's contract.
    unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
}
