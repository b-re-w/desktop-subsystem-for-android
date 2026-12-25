//! Folders on Windows.

use std::io;
use std::path::Path;

/// NTFS keeps the names of a folder in its journal, and a change of them is whole after a loss of power.
pub fn sync_folder(_folder: &Path) -> io::Result<()> {
    Ok(())
}
