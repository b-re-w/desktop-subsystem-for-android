//! A user's own folders on Linux and macOS, by their modes.

use std::fs::{DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

const OWN: u32 = 0o700;

pub fn close(folder: &Path) -> io::Result<()> {
    std::fs::set_permissions(folder, Permissions::from_mode(OWN))
}

pub fn make(folder: &Path) -> io::Result<()> {
    DirBuilder::new().mode(OWN).create(folder)
}
