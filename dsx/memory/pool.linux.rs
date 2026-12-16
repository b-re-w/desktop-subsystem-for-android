//! A pool on Linux: a file that exists only in memory, mapped shared for its whole length.
//! A page takes host memory when it is first touched, through whichever mapping, so
//! committing has nothing to do; punching a hole gives the memory back.

use std::io::{Error, ErrorKind, Result};

pub(crate) struct Section {
    file: libc::c_int,
    view: *mut u8,
    len: usize,
    // Whether this view may hold code: the maker's does.
    code: bool,
}

// SAFETY: the view is raw memory reached through pointers the callers answer for, and the
// descriptor is of a file any thread may use.
unsafe impl Send for Section {}
// SAFETY: as above.
unsafe impl Sync for Section {}

impl Section {
    pub(crate) fn create(len: u64, room: u64) -> Result<Self> {
        if room != 0 {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "this host has no room for pages of files yet",
            ));
        }
        // No name in any file system, and closed in a program this process starts: a guest
        // process is given a descriptor of its own.
        let name = c"pool".as_ptr();
        // The file may hold code, said outright where the host knows the flag. A host from
        // before the flag refuses it and allows code anyway.
        // SAFETY: the name is a string that ends in a zero byte; the flags are plain values.
        let mut file = unsafe { libc::memfd_create(name, libc::MFD_CLOEXEC | libc::MFD_EXEC) };
        if file < 0 && Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
            // SAFETY: as above.
            file = unsafe { libc::memfd_create(name, libc::MFD_CLOEXEC) };
        }
        if file < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: the descriptor was made above and is this function's own.
        if unsafe { libc::ftruncate(file, len as libc::off_t) } != 0 {
            let error = Error::last_os_error();
            // SAFETY: the descriptor is this function's to close on failure.
            unsafe { libc::close(file) };
            return Err(error);
        }
        // SAFETY: the descriptor is owned by the result.
        unsafe { Self::map(file, len, true) }
    }

    /// # Safety
    ///
    /// `handle` is this process's own descriptor of a pool's file of at least `len` bytes.
    /// The result owns it.
    pub(crate) unsafe fn open(handle: usize, len: u64) -> Result<Self> {
        // SAFETY: the caller's contract.
        unsafe { Self::map(handle as libc::c_int, len, false) }
    }

    /// # Safety
    ///
    /// As [`Section::open`].
    unsafe fn map(file: libc::c_int, len: u64, code: bool) -> Result<Self> {
        // SAFETY: a new mapping anywhere the host chooses; nothing of this process is touched.
        let view = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file,
                0,
            )
        };
        if view == libc::MAP_FAILED {
            let error = Error::last_os_error();
            // SAFETY: the descriptor is this function's to close on failure.
            unsafe { libc::close(file) };
            return Err(error);
        }
        Ok(Self {
            file,
            view: view.cast(),
            len: len as usize,
            code,
        })
    }

    pub(crate) fn handle(&self) -> usize {
        self.file as usize
    }

    pub(crate) fn base(&self) -> *mut u8 {
        self.view
    }

    pub(crate) fn parts(&self) -> *const u64 {
        std::ptr::null()
    }

    pub(crate) fn commit(&self, _at: u64, _len: u64) -> Result<()> {
        Ok(())
    }

    pub(crate) fn allow_code(&self, at: u64, len: u64) -> Result<()> {
        if !self.code {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "only the process that made the pool runs code in it",
            ));
        }
        // SAFETY: the range is inside the view, as `Pool` checked; the pages keep their
        // contents.
        let done = unsafe {
            libc::mprotect(
                self.view.add(at as usize).cast(),
                len as usize,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            )
        };
        if done != 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    // Punching a hole takes the pages out of every process's mapping, so none has to let go.
    pub(crate) fn let_go(&self, _at: u64, _len: u64) {}

    pub(crate) fn discard(&self, at: u64, len: u64, _behind: bool) -> Result<()> {
        // SAFETY: the range is inside the file, as `Pool` checked; the call drops the pages'
        // contents in every mapping and nothing else.
        let done = unsafe {
            libc::fallocate(
                self.file,
                libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                at as libc::off_t,
                len as libc::off_t,
            )
        };
        if done != 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        // SAFETY: the mapping and the descriptor are this value's own.
        unsafe {
            libc::munmap(self.view.cast(), self.len);
            libc::close(self.file);
        }
    }
}
