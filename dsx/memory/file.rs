//! A host file as memory: what a guest process maps when its program maps a file.
//!
//! The pages of a [`FileMemory`] are the host's own cache of the file. Whoever reads or writes
//! the file with the host's calls sees the same bytes, and reading a file this way takes no
//! memory beyond that cache. The kernel's process opens the file and gives each guest process
//! that maps it a handle of its own.
//!
//! On a host with compartments (Windows) the guest process attaches views of the file to its
//! compartment. On Linux it maps the file's pages from the file's descriptor at the guest address
//! itself, so there is nothing between the guest's code and the host's cache.

use std::fs::File;
use std::io::Result;

#[cfg_attr(windows, path = "file.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "file.linux.rs")]
#[cfg_attr(target_os = "macos", path = "file.macos.rs")]
mod host;

/// A file that can be attached as memory.
///
/// On a host that refuses to shorten a file while memory of it is in use (Windows), it refuses
/// while this, a handle given of it or a view of it is there. Where the host lets the file be
/// shortened meanwhile (Linux), a page past its new end faults when it is touched.
pub struct FileMemory {
    section: host::Section,
    len: u64,
    write: bool,
    name: u64,
}

impl FileMemory {
    /// The memory of `file` as long as it is now, for writing too when `write` says so. The
    /// file is open for that, and has at least one byte.
    pub fn of(file: &File, write: bool) -> Result<Self> {
        Ok(Self {
            section: host::Section::of(file, write)?,
            len: file.metadata()?.len(),
            write,
            name: 0,
        })
    }

    /// The same, for the file that the kernel calls `name`, which no other file has while this is there.
    pub fn named(self, name: u64) -> Self {
        Self { name, ..self }
    }

    /// What the kernel calls the file ([`FileMemory::named`]), or 0.
    pub(crate) fn name(&self) -> u64 {
        self.name
    }

    /// How many bytes the file had when this was made. A file that has grown since needs a new
    /// one for what it grew by.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the file had no bytes. The host makes no memory of such a file.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether it is for writing too.
    pub fn is_writable(&self) -> bool {
        self.write
    }

    /// This process's handle of it, which [`crate::Change::MapFile`] names.
    pub fn handle(&self) -> u32 {
        self.section.handle()
    }
}

/// The `file` of a [`Held`] that is of the pool and of no file: no handle is 0.
pub const POOL: u32 = 0;

/// The pages that a process holds of a part of a file, or of the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    /// The file, as the process calls it ([`FileMemory::handle`]), or [`POOL`].
    pub file: u32,
    /// Where the part of [`crate::VIEW`] bytes begins in the file.
    pub at: u64,
    /// Which of its pages, the first in the lowest bit.
    pub pages: u16,
}

/// A part of a file, or of the pool, that a process shows, and where: what somebody else needs to see for
/// itself which pages of it the process holds. One of no bytes says only where the file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    /// The file, as [`Held::file`] has it.
    pub file: u32,
    /// How many bytes it has.
    pub len: u32,
    /// Where it begins in the file, a multiple of [`crate::VIEW`].
    pub at: u64,
    /// Its first byte in the process's memory.
    pub base: u64,
}

/// How much of a file one view of a guest process shows. Making a view, attaching it and letting go
/// of it are each a call to the host whatever its length, so one serves the pages of a file that
/// lie near each other. It is no longer because the host has a page of tables for each 2 MiB of
/// addresses that a process holds a page in: views as long as that would each take one.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) const SHOWN: u64 = 4 * crate::VIEW;

/// A part of a file in this process's memory: [`SHOWN`] bytes, or what the file has of them.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) struct View(host::View);

#[cfg(any(windows, target_os = "macos"))]
impl View {
    /// The view of `file` from byte `at`, a multiple of [`SHOWN`].
    pub(crate) fn of(file: u32, at: u64, write: bool) -> Result<Self> {
        debug_assert!(at % SHOWN == 0);
        host::View::of(file, at, write).map(Self)
    }

    /// Where the view begins in this process.
    pub(crate) fn base(&self) -> *mut u8 {
        self.0.base()
    }

    /// How many bytes it shows: whole pages, the last of which may go on past the file's end.
    pub(crate) fn len(&self) -> u64 {
        self.0.len().div_ceil(crate::PAGE) * crate::PAGE
    }

    /// Has this process hold none of the view's pages. They stay shown and in the host's cache of
    /// the file, where the next touch finds them.
    #[cfg(windows)]
    pub(crate) fn rest(&self) {
        self.0.rest();
    }

    /// How many bytes of this process's memory it is: whole pages of the host's, which may go on
    /// past [`View::len`] where the host's page is larger than the guest's.
    pub(crate) fn span(&self) -> u64 {
        #[cfg(windows)]
        return self.len();
        #[cfg(target_os = "macos")]
        self.0.span()
    }
}
