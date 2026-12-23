//! A table on Linux: private memory with nothing set aside, which the host gives a page of as it
//! is first written.

use std::io::{Error, Result};

pub(super) fn page() -> usize {
    // SAFETY: the call only answers a number.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

pub(super) fn reserve(len: usize) -> Result<*mut u8> {
    // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return Err(Error::last_os_error());
    }
    // One entry written would otherwise take a huge page, which is a large part of the table.
    // SAFETY: the range was made above.
    if unsafe { libc::madvise(base, len, libc::MADV_NOHUGEPAGE) } != 0 {
        no_small_pages(&Error::last_os_error());
    }
    Ok(base.cast())
}

/// Says once that the host may take more memory than a table uses. A kernel with no huge pages
/// refuses the advice too, and does as it asks: that costs nothing, and nothing is said.
fn no_small_pages(why: &Error) {
    static SAID: std::sync::Once = std::sync::Once::new();
    if std::path::Path::new("/sys/kernel/mm/transparent_hugepage").exists() {
        SAID.call_once(|| {
            eprintln!(
                "the host does not keep a table of the kernel's process in small pages ({why}): \
                 one entry in use may take a whole huge page of memory"
            );
        });
    }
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
    // Private memory reads as zeros after this.
    // SAFETY: the caller's contract.
    if unsafe { libc::madvise(at.cast(), len, libc::MADV_DONTNEED) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// # Safety
///
/// `base` is a whole reserved range of `len` bytes, which nobody has any more.
pub(super) unsafe fn release(base: *mut u8, len: usize) {
    // SAFETY: the caller's contract.
    unsafe { libc::munmap(base.cast(), len) };
}
