//! Folders on Windows.

use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
};

/// Windows flushes a folder to whoever may add to it, files or only folders: an ordinary user has just
/// the latter at the top of the system's drive. Until then a new name is only in the volume's
/// log in memory, while another volume may have on its disk what was done after it.
pub fn sync_folder(folder: &Path) -> io::Result<()> {
    let open = |right| {
        OpenOptions::new()
            .access_mode(right)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(folder)
    };
    match open(FILE_ADD_FILE) {
        Err(why) if why.kind() == io::ErrorKind::PermissionDenied => open(FILE_ADD_SUBDIRECTORY),
        opened => opened,
    }?
    .sync_all()
}
