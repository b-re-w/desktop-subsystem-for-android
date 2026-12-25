//! Memory of this process's own for a compartment: its page tables, and the pages it is given at
//! its start.

#[cfg_attr(windows, path = "pages.mingw.rs")]
#[cfg_attr(target_os = "macos", path = "pages.macos.rs")]
mod host;

/// Host memory, zeroed, for attaching to a compartment: it starts and ends on a page of the
/// host's, which is all the hypervisor attaches.
///
/// It comes from the host itself and not from this process's allocator, which would take a page
/// more for each to have it start on one, and write the zeros. A page takes memory once it is
/// touched here, and the host has all of it back as soon as the value goes.
pub struct Pages {
    /// Where it starts, for who attaches it and keeps no borrow of it meanwhile.
    pub(crate) start: *mut u8,
    len: usize,
}

impl Pages {
    /// `len` bytes, rounded up to whole pages of the host's.
    pub fn new(len: usize) -> Self {
        let len = len.div_ceil(host::PAGE).max(1) * host::PAGE;
        let start = host::make(len);
        if start.is_null() {
            let layout = std::alloc::Layout::from_size_align(len, host::PAGE);
            std::alloc::handle_alloc_error(layout.expect("a page aligned layout"));
        }
        Pages { start, len }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: the memory is `len` bytes, and zeros until something is written.
        unsafe { std::slice::from_raw_parts(self.start, self.len) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and `self` is borrowed for writing.
        unsafe { std::slice::from_raw_parts_mut(self.start, self.len) }
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        // SAFETY: the memory is this value's own, of that length, and is not used again.
        unsafe { host::let_go(self.start, self.len) }
    }
}

// SAFETY: the memory is owned and has no thread affinity.
unsafe impl Send for Pages {}
// SAFETY: a shared reference only reads the memory, as a shared slice does.
unsafe impl Sync for Pages {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr1_whole_pages_are_zeros_with_nothing_beside_them() {
        for len in [1, host::PAGE, host::PAGE + 1, 64 << 10] {
            let mut pages = Pages::new(len);
            assert_eq!(pages.len(), len.next_multiple_of(host::PAGE));
            assert_eq!(pages.bytes().as_ptr() as usize % host::PAGE, 0);
            assert!(pages.bytes().iter().all(|&byte| byte == 0));
            pages.bytes_mut().fill(7);
            assert!(pages.bytes().iter().all(|&byte| byte == 7));
        }
    }
}
