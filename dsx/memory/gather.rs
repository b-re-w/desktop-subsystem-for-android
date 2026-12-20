//! Pieces of a pool, side by side in one more view of this process.
//!
//! A kernel hands a device's memory out as pieces of its pool that need not lie together: what it
//! has free in pieces of [`crate::VIEW`] bytes. The process that made the pool reaches each piece
//! where the pool's view has it already, but a device of the host writes a picture or a stream of
//! sound as one run of bytes. So the pieces are shown once more, in their order, at addresses that
//! follow each other. Nothing is copied and nothing more is committed: these are the same pages,
//! which the kernel and the guest process that maps them see too.
//!
//! The pieces stay the kernel's. It does not hand them out again before this view is gone, which
//! it hears of from whoever keeps the view.

use crate::{Pool, VIEW};
use std::io::{Error, ErrorKind, Result};

#[cfg_attr(windows, path = "gather.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "gather.linux.rs")]
mod host;

/// A range of this process's own views of lent pieces, which another part of the program maps
/// where it wants them: a piece's pages there are committed, a whole piece at a time, when they
/// are first touched (`Pool::reserve`), as they are in a [`Gathered`] view. Until this is
/// dropped.
#[cfg(windows)]
pub struct CommittedOnTouch {
    base: *mut u8,
}

// SAFETY: only the address is kept, to name the range when this goes.
#[cfg(windows)]
unsafe impl Send for CommittedOnTouch {}
// SAFETY: as above.
#[cfg(windows)]
unsafe impl Sync for CommittedOnTouch {}

#[cfg(windows)]
impl CommittedOnTouch {
    /// Watches the `len` bytes at `base`, for reading alone or for writing too.
    ///
    /// # Safety
    ///
    /// Each piece of [`VIEW`] bytes from `base` is a view of a lent piece's section, or a
    /// placeholder, for as long as this lives, and nothing else is there.
    pub unsafe fn new(base: *mut u8, len: usize, write: bool) -> Result<Self> {
        use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE};
        let protect = if write { PAGE_READWRITE } else { PAGE_READONLY };
        host::watch(base, len, protect)?;
        Ok(Self { base })
    }
}

#[cfg(windows)]
impl Drop for CommittedOnTouch {
    fn drop(&mut self) {
        host::unwatch(self.base);
    }
}

/// The pieces of a pool that one view shows side by side.
pub struct Gathered {
    host: host::View,
    len: usize,
}

impl Gathered {
    /// Shows the pieces of `pool` that begin at `pieces`, each a place in the pool that is a
    /// multiple of [`VIEW`], one after the other from the view's start.
    pub fn new(pool: &Pool, pieces: &[u64]) -> Result<Self> {
        if pieces.is_empty() {
            return Err(Error::new(ErrorKind::InvalidInput, "no pieces to show"));
        }
        for &piece in pieces {
            let inside = piece.checked_add(VIEW).is_some_and(|end| end <= pool.len());
            if piece % VIEW != 0 || !inside {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "a piece is not a whole piece of the pool",
                ));
            }
        }
        Ok(Self {
            host: host::View::new(pool, pieces)?,
            len: pieces.len() * VIEW as usize,
        })
    }

    /// Shows `sections`, each a section of the host's of [`VIEW`] bytes that this process has a
    /// handle of, one after the other from the view's start: for reading alone, or for writing
    /// too. The handles stay the caller's, who may close them once this returns: the view keeps
    /// the memory for as long as it lives.
    #[cfg(windows)]
    pub fn of_sections(sections: &[usize], write: bool) -> Result<Self> {
        use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE};
        if sections.is_empty() {
            return Err(Error::new(ErrorKind::InvalidInput, "no pieces to show"));
        }
        let protect = if write { PAGE_READWRITE } else { PAGE_READONLY };
        Ok(Self {
            host: host::View::sections(sections, protect)?,
            len: sections.len() * VIEW as usize,
        })
    }

    /// Shows the first `len` bytes of `file`, a file of the host's own that this process has a
    /// descriptor of, shared: for reading alone, or for writing too. The descriptor stays the
    /// caller's, who may close it once this returns: the view keeps the file for as long as it
    /// lives.
    #[cfg(target_os = "linux")]
    pub fn of_file(file: std::os::fd::BorrowedFd<'_>, len: usize, write: bool) -> Result<Self> {
        if len == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "no bytes to show"));
        }
        Ok(Self {
            host: host::View::file(file, len, write)?,
            len,
        })
    }

    /// Shows `files` one after the other from the view's start, the first `len` bytes of each,
    /// shared: for reading alone, or for writing too. Every length but the last is a whole number
    /// of pages, so each file starts where the one before ends. The descriptors stay the caller's,
    /// who may close them once this returns: the view keeps the files for as long as it lives.
    #[cfg(target_os = "linux")]
    pub fn of_files(files: &[(std::os::fd::BorrowedFd<'_>, usize)], write: bool) -> Result<Self> {
        let len = files.iter().map(|&(_, len)| len).sum::<usize>();
        if len == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "no bytes to show"));
        }
        Ok(Self {
            host: host::View::files(files, len, write)?,
            len,
        })
    }

    /// The first byte of the view in this process. The bytes stay there for as long as this
    /// lives.
    pub fn as_ptr(&self) -> *mut u8 {
        self.host.base()
    }

    /// How many bytes the view shows: [`VIEW`] for each piece.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the view shows nothing. It never does.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
