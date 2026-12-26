//! Whole pages from Windows.

use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};

/// The size of a page, on every processor Windows runs on here.
pub const PAGE: usize = 4 << 10;

/// `len` bytes of zeros, in whole pages. Null when the host has no memory for them.
pub fn make(len: usize) -> *mut u8 {
    // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
    unsafe {
        VirtualAlloc(
            std::ptr::null(),
            len,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_READWRITE,
        )
    }
    .cast()
}

/// # Safety
///
/// `start` came from [`make`], and nothing uses the memory any more.
pub unsafe fn let_go(start: *mut u8, _len: usize) {
    // SAFETY: the caller's contract; the range goes whole.
    unsafe { VirtualFree(start.cast(), 0, MEM_RELEASE) };
}
