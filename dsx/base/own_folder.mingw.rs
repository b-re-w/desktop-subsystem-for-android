//! A user's own folders on Windows, by their access lists.

use std::io;
use std::path::Path;

use crate::folder_access::{protect_folder_as, users_folder_sddl};
use crate::user::current_user_sid;

pub fn close(folder: &Path) -> io::Result<()> {
    let sddl = users_folder_sddl(&current_user_sid()?);
    // Windows writes the new list to all that is in the folder too, in place of what it had from
    // the folder it was in before.
    protect_folder_as(folder, &sddl).map_err(io::Error::other)
}

pub fn make(folder: &Path) -> io::Result<()> {
    std::fs::create_dir(folder)?;
    let closed = close(folder);
    if closed.is_err() {
        let _ = std::fs::remove_dir(folder);
    }
    closed
}
