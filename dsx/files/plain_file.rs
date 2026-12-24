//! Reading a file, or writing on at its end, without following a link put in its place.
//!
//! A host may write a file, such as a log, with more rights than the user who can change the
//! folder it is in. A link there would have the host write into any file the link names, so the
//! file must be a plain one with one name, and it is opened as itself: a link put there between
//! a look and the opening leads nowhere.

use std::fs::File;
use std::path::Path;

#[cfg_attr(windows, path = "plain_file.mingw.rs")]
#[cfg_attr(unix, path = "plain_file.posix.rs")]
mod host;

pub use host::Folders;

/// Makes the folders from `root`, which must be there, down to `inner`, and refuses one that is
/// a link. On Windows no program can move or replace them while the answer is kept.
pub fn folders(root: &Path, inner: &Path) -> Result<Folders, String> {
    host::folders(root, inner)
}

/// Refuses what is at `path` unless it is a plain file with one name, or nothing.
pub fn check(path: &Path) -> Result<(), String> {
    host::check(path)
}

/// Opens the plain file at `path` to write on at its end, making it when nothing is there.
pub fn append(path: &Path) -> Result<File, String> {
    host::append(path)
}

/// Opens the plain file at `path` to read it.
pub fn read(path: &Path) -> Result<File, String> {
    host::read(path)
}
