//! A room on Linux: pages from `mmap`.

use std::io;
use std::ptr;

pub fn take(size: usize, backed: bool) -> io::Result<*mut u8> {
    let (access, kind) = if backed {
        (libc::PROT_READ | libc::PROT_WRITE, 0)
    } else {
        (libc::PROT_NONE, libc::MAP_NORESERVE)
    };
    // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
    let address = unsafe {
        libc::mmap(
            ptr::null_mut(),
            size,
            access,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | kind,
            -1,
            0,
        )
    };
    if address == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(address.cast())
}

pub fn allow_code(address: *mut u8, size: usize) -> io::Result<()> {
    let access = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
    // SAFETY: the range is pages of a room this process owns.
    if unsafe { libc::mprotect(address.cast(), size, access) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn give_back(address: *mut u8, size: usize) {
    // SAFETY: the range is exactly what `take` got from mmap.
    unsafe {
        libc::munmap(address.cast(), size);
    }
}
