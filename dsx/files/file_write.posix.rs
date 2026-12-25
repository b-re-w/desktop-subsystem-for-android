//! Folders on hosts where one is opened and flushed like a file.

use std::fs::File;
use std::io;
use std::path::Path;

pub fn sync_folder(folder: &Path) -> io::Result<()> {
    let here = Path::new(".");
    let folder = if folder.as_os_str().is_empty() {
        here
    } else {
        folder
    };
    File::open(folder)?.sync_all()
}
