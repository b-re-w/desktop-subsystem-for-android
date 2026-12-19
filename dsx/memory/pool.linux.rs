//! A pool on Linux: a file that exists only in memory. The process that made it maps it shared
//! for its whole length; a guest process has only its descriptor ([`PoolFile`]) and maps the
//! pages it uses. A page takes host memory when it is first touched, through whichever mapping
//! or call, so committing has nothing to do; punching a hole gives the memory back.

use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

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

    /// Maps the `len` bytes of `code` from byte `from` at `at`, privately: for running, and for
    /// writing as a copy.
    pub(crate) fn show_code(
        &self,
        at: u64,
        code: &crate::code::host::Code,
        from: u64,
        len: u64,
    ) -> Result<()> {
        if !self.code {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "only the process that made the pool runs code in it",
            ));
        }
        // SAFETY: the range is inside the view, as `Pool` checked, and nothing uses it yet; the
        // mapping takes its place.
        let view = unsafe {
            libc::mmap(
                self.view.add(at as usize).cast(),
                len as usize,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_FIXED,
                code.descriptor(),
                from as libc::off_t,
            )
        };
        if view == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    /// Of the pages in the `len` bytes from `at`, as /proc/self/smaps counts them: those of the
    /// file in memory, and those that were written and are this process's own (anonymous).
    pub(crate) fn code_pages(&self, at: u64, len: u64) -> Result<crate::CodePages> {
        let start = self.view as u64 + at;
        let end = start + len;
        let maps = std::fs::read_to_string("/proc/self/smaps")?;
        let mut pages = crate::CodePages::default();
        let mut inside = false;
        let mut resident = 0;
        for line in maps.lines() {
            let field = |name: &str| {
                (line.strip_prefix(name))
                    .and_then(|rest| rest.trim().strip_suffix("kB"))
                    .and_then(|kib| kib.trim().parse::<u64>().ok())
                    .map(|kib| kib << 10)
            };
            if let Some((range, _)) = line.split_once(' ') {
                if let Some((from, to)) = range.split_once('-') {
                    if let (Ok(from), Ok(to)) =
                        (u64::from_str_radix(from, 16), u64::from_str_radix(to, 16))
                    {
                        // The pool's own pages are its file in memory; the image's are of
                        // the image file.
                        inside = from >= start && to <= end && !line.contains("/memfd:");
                        continue;
                    }
                }
            }
            if !inside {
                continue;
            }
            if let Some(rss) = field("Rss:") {
                resident = rss;
            } else if let Some(anonymous) = field("Anonymous:") {
                pages.own += anonymous;
                pages.cached += resident.saturating_sub(anonymous);
            }
        }
        Ok(pages)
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

    pub(crate) fn piece(&self, _at: u64) -> Option<(usize, u64)> {
        None
    }

    pub(crate) fn committed_pieces(&self) -> Vec<u64> {
        Vec::new()
    }

    pub(crate) fn shut(&self, at: u64, len: u64, shut: bool) -> Result<()> {
        let access = match shut {
            true => libc::PROT_NONE,
            false => libc::PROT_READ | libc::PROT_WRITE,
        };
        // SAFETY: the range is inside the view, as `Pool` checked; the pages keep their contents
        // and only this view changes.
        if unsafe { libc::mprotect(self.view.add(at as usize).cast(), len as usize, access) } != 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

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

/// A pool as a guest process has it on Linux: the descriptor of the pool's file, and no view of
/// it.
///
/// The process maps from the file the pages its address space has ([`crate::AddressSpace`]),
/// the pages of its queue of changes ([`crate::Changes::map`]), and nothing else of the pool. It
/// reads and writes what the kernel asks of the kernel's memory with `pread` and `pwrite`, so the
/// kernel's memory is reachable without a mapping of it.
pub struct PoolFile {
    file: OwnedFd,
    len: u64,
}

impl PoolFile {
    /// The pool of `len` bytes whose file `handle` is, as its maker gave it
    /// ([`crate::Pool::handle`]).
    ///
    /// # Safety
    ///
    /// `handle` is this process's own descriptor of a pool's file of `len` bytes, and nothing
    /// else uses or closes it.
    pub unsafe fn open(handle: usize, len: u64) -> Self {
        Self {
            // SAFETY: the caller's contract.
            file: unsafe { OwnedFd::from_raw_fd(handle as libc::c_int) },
            len,
        }
    }

    /// The pool's length in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the pool has no pages. It never has none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn descriptor(&self) -> libc::c_int {
        self.file.as_raw_fd()
    }

    fn check(&self, at: u64, len: u64) -> Result<()> {
        match at.checked_add(len) {
            Some(end) if end <= self.len => Ok(()),
            // No message: a guest process reads the pool from a signal handler, which takes nothing
            // from the program's allocator.
            _ => Err(ErrorKind::InvalidInput.into()),
        }
    }

    /// Copies the bytes at `at` of the pool into `into`.
    pub fn read(&self, at: u64, into: &mut [u8]) -> Result<()> {
        // SAFETY: `into` is this many bytes that may be written.
        unsafe { self.read_to(at, into.as_mut_ptr(), into.len() as u64) }
    }

    /// Copies `from` into the bytes at `at` of the pool.
    pub fn write(&self, at: u64, from: &[u8]) -> Result<()> {
        // SAFETY: `from` is this many bytes that may be read.
        unsafe { self.write_from(at, from.as_ptr(), from.len() as u64) }
    }

    /// Copies the `len` bytes at `at` of the pool to `into`.
    ///
    /// # Safety
    ///
    /// `into` is `len` bytes of this process that may be written.
    pub(crate) unsafe fn read_to(&self, at: u64, into: *mut u8, len: u64) -> Result<()> {
        self.check(at, len)?;
        let mut done = 0;
        while done < len {
            // SAFETY: the caller's contract; the call writes at most what is left of `into`.
            let read = unsafe {
                libc::pread(
                    self.descriptor(),
                    into.add(done as usize).cast(),
                    (len - done) as usize,
                    (at + done) as libc::off_t,
                )
            };
            match read {
                0 => return Err(ErrorKind::UnexpectedEof.into()),
                read if read < 0 => {
                    let error = Error::last_os_error();
                    if error.kind() != ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
                read => done += read as u64,
            }
        }
        Ok(())
    }

    /// Copies the `len` bytes at `from` into the pool at `at`.
    ///
    /// # Safety
    ///
    /// `from` is `len` bytes of this process that may be read.
    pub(crate) unsafe fn write_from(&self, at: u64, from: *const u8, len: u64) -> Result<()> {
        self.check(at, len)?;
        let mut done = 0;
        while done < len {
            // SAFETY: the caller's contract; the call reads at most what is left of `from`.
            let written = unsafe {
                libc::pwrite(
                    self.descriptor(),
                    from.add(done as usize).cast(),
                    (len - done) as usize,
                    (at + done) as libc::off_t,
                )
            };
            match written {
                0 => return Err(ErrorKind::WriteZero.into()),
                written if written < 0 => {
                    let error = Error::last_os_error();
                    if error.kind() != ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
                written => done += written as u64,
            }
        }
        Ok(())
    }

    /// Has the `len` bytes at `at` of the pool read as zeros, with no memory behind them.
    pub(crate) fn zero(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len)?;
        // SAFETY: the range is inside the file; the call drops the pages' contents and nothing
        // else.
        let done = unsafe {
            libc::fallocate(
                self.descriptor(),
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
