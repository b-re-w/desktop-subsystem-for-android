//! The files of a user's Android disk, held while the service works on them.

use std::path::Path;

/// Holds the folders of a user's Android disk `disk` in their own folder `root`, and checks
/// the disk and the files beside it are plain files, for as long as the service works on them
/// (see `dsx_files::safe_fs`). Without `root`, the disk is in a folder only the service writes.
pub fn guard_android_disk(
    root: Option<&Path>,
    disk: &Path,
) -> Result<Vec<crate::safe_fs::GuardedDir>, String> {
    let Some(root) = root else {
        return Ok(Vec::new());
    };
    let version = disk.with_extension("image-version");
    let partial = disk.with_extension("vhdx.new");
    // The record of the size the disk's partition table was fitted to.
    let fitted = dsa_host_vm::disk::fitted_file(disk);
    // What giving the disk's space back after a stop came to.
    let returned = dsa_host_vm::disk::returned_file(disk);
    crate::safe_fs::guard_files(root, &[disk, &version, &partial, &fitted, &returned])
}
