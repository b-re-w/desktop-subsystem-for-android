//! Whole pages from macOS.

/// The size of a page of the host's on Apple silicon.
pub const PAGE: usize = 16 << 10;

/// `len` bytes of zeros, in whole pages. Null when the host has no memory for them.
pub fn make(len: usize) -> *mut u8 {
    // SAFETY: a new mapping anywhere the system chooses; nothing of this process is touched.
    let start = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    match start {
        libc::MAP_FAILED => std::ptr::null_mut(),
        start => start.cast(),
    }
}

/// # Safety
///
/// `start` came from [`make`] with this `len`, and nothing uses the memory any more.
pub unsafe fn let_go(start: *mut u8, len: usize) {
    // SAFETY: the caller's contract; the mapping goes whole.
    unsafe { libc::munmap(start.cast(), len) };
}
