//! Plain files on Windows, opened as themselves whatever a reparse point at them leads to.

use crate::safe_fs;
use std::fs::File;
use std::path::Path;

/// The folders, held open.
#[derive(Debug)]
pub struct Folders {
    _held: Vec<safe_fs::GuardedDir>,
}

pub fn folders(root: &Path, inner: &Path) -> Result<Folders, String> {
    safe_fs::make_below(root, inner).map(|_held| Folders { _held })
}

pub fn check(path: &Path) -> Result<(), String> {
    safe_fs::check_itself(path)
}

pub fn append(path: &Path) -> Result<File, String> {
    safe_fs::append_itself(path)
}

pub fn read(path: &Path) -> Result<File, String> {
    safe_fs::read_itself(path)
}
