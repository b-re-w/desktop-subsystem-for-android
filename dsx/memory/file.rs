//! A host file as memory: what a guest process attaches when its program maps a file.
//!
//! The pages of a [`FileMemory`] are the host's own cache of the file. Whoever reads or writes
//! the file with the host's calls sees the same bytes, and reading a file this way takes no
//! memory beyond that cache. The kernel's process opens the file and gives each guest process
//! that maps it a handle of its own ([`crate::Peer::give`]).

use crate::PAGE;
use std::fs::File;
use std::io::Result;

#[path = "file.mingw.rs"]
mod host;

/// How much of a file one view shows. The host places a view only at a multiple of it.
pub(crate) const VIEW: u64 = 64 << 10;

/// A file that can be attached as memory.
///
/// The host refuses to shorten the file while this, a handle given of it or a view of it is
/// there.
pub struct FileMemory(host::Section);

impl FileMemory {
    /// The memory of `file` as long as it is now, for writing too when `write` says so. The
    /// file is open for that, and has at least one byte.
    pub fn of(file: &File, write: bool) -> Result<Self> {
        host::Section::of(file, write).map(Self)
    }

    /// This process's handle of it, which [`crate::Change::MapFile`] names.
    pub fn handle(&self) -> u32 {
        self.0.handle()
    }
}

/// A part of a file in this process's memory: [`VIEW`] bytes, or what the file has of them.
pub(crate) struct View(host::View);

impl View {
    /// The view of `file` from byte `at`, a multiple of [`VIEW`].
    pub(crate) fn of(file: u32, at: u64, write: bool) -> Result<Self> {
        debug_assert!(at % VIEW == 0);
        host::View::of(file, at, write).map(Self)
    }

    /// Where the view begins in this process.
    pub(crate) fn base(&self) -> *mut u8 {
        self.0.base()
    }

    /// How many bytes it shows: whole pages, the last of which may go on past the file's end.
    pub(crate) fn len(&self) -> u64 {
        self.0.len().div_ceil(PAGE) * PAGE
    }
}
