//! A room on Windows: pages from `VirtualAlloc`.

use std::io;
use std::ptr;

use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
    PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, PAGE_READWRITE,
};

pub fn take(size: usize, backed: bool) -> io::Result<*mut u8> {
    let (kind, access) = if backed {
        (MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
    } else {
        (MEM_RESERVE, PAGE_NOACCESS)
    };
    // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
    let address = unsafe { VirtualAlloc(ptr::null(), size, kind, access) };
    if address.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(address.cast())
}

pub fn allow_code(address: *mut u8, size: usize) -> io::Result<()> {
    let mut before = 0;
    // SAFETY: the range is committed pages of a room this process owns.
    let done = unsafe { VirtualProtect(address.cast(), size, PAGE_EXECUTE_READWRITE, &mut before) };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn give_back(address: *mut u8, _size: usize) {
    // SAFETY: `address` is the start of a range `take` got from VirtualAlloc.
    unsafe {
        VirtualFree(address.cast(), 0, MEM_RELEASE);
    }
}
