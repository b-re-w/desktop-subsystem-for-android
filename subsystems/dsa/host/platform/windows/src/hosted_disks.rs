//! The disks Android reads when its kernel is a program of this host, on Windows
//! (`dsa_host_core::hosted_boot` says what they hold and how the kernel is told of them).
//!
//! - The system disk is the uncompressed copy of the image's, which the service makes from the
//!   image's `system.vhdx` at the lowest priority Windows has, after the image was installed or
//!   downloaded, and checks against the hash the image's signed `image.json` gives. It is a raw
//!   disk (`<version>.img`) in the machine's `kernel-disks` folder, where only SYSTEM writes and
//!   users read ([`KERNEL_DISKS_SDDL`]): the kernel runs as the user, and reads it through
//!   Windows' file cache, which is then the only copy of Android's system files.
//! - The user's disk is a sparse file in the user's own folder, beside their other Android
//!   files: only what Android writes takes room on the host's disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsa_host_core::direct_mapped_disk::{worker::CurrentImage, DirectMappedImages, Store};
use dsa_host_core::hosted_boot::{new_data_bytes, DATA_FILE};

/// The `kernel-disks` folder: SYSTEM writes; administrators read and may delete (an uninstall
/// removes it); users read, since each user's kernel opens its system disk as that user, read
/// only. Inherited by what the folder holds.
pub const KERNEL_DISKS_SDDL: &str =
    "D:P(A;OICI;FA;;;SY)(A;OICI;0x1300e9;;;BA)(A;OICI;0x1200a9;;;BU)";

/// The folder in the user's Android folder that holds the user's disk.
pub const USER_DISK_FOLDER: &str = "kernel-disk";

/// Starts the service's maker of the system disk copies over `folder`, made and closed to all
/// but SYSTEM's writing first ([`KERNEL_DISKS_SDDL`]), for the image `current` names.
pub fn start(
    folder: &Path,
    current: CurrentImage,
    log: dsa_host_core::direct_mapped_disk::worker::Log,
) -> Arc<DirectMappedImages> {
    if let Err(why) = fs::create_dir_all(folder) {
        log(&format!(
            "kernel disks: creating {}: {why}",
            folder.display()
        ));
    }
    if let Err(why) = crate::folder_access::protect_folder_as(folder, KERNEL_DISKS_SDDL) {
        log(&format!("kernel disks: {why}"));
    }
    DirectMappedImages::start(
        Store::raw(folder),
        current,
        Box::new(crate::pmem_disk::lower_this_thread),
        log,
    )
}

/// The folder of the user's disk, whose Android disk of a VM is `vm_disk`: beside it.
pub fn user_disk_folder(vm_disk: &Path) -> PathBuf {
    vm_disk.parent().map_or_else(
        || PathBuf::from(USER_DISK_FOLDER),
        |dir| dir.join(USER_DISK_FOLDER),
    )
}

/// The user's disk in `folder`, made when there is none yet as a sparse file of `size_gb` GiB;
/// returns its size in bytes, which the kernel's partition list follows.
pub fn prepare_data_disk(folder: &Path, size_gb: u32) -> Result<u64, String> {
    let disk = folder.join(DATA_FILE);
    match fs::metadata(&disk) {
        Ok(found) => return Ok(found.len()),
        Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("reading {}: {why}", disk.display()))
        }
        Err(_) => {}
    }
    fs::create_dir_all(folder).map_err(|why| format!("creating {}: {why}", folder.display()))?;
    // Made under another name and renamed once it has its size, so a disk is either whole or
    // not there.
    let making = folder.join(format!("{DATA_FILE}.new"));
    let file =
        fs::File::create(&making).map_err(|why| format!("creating {}: {why}", making.display()))?;
    drop(file);
    // Sparse before it has a size, so the size takes no room.
    crate::disk_return::make_sparse(&making)?;
    let bytes = new_data_bytes(size_gb);
    fs::OpenOptions::new()
        .write(true)
        .open(&making)
        .and_then(|file| file.set_len(bytes))
        .map_err(|why| format!("sizing {}: {why}", making.display()))?;
    fs::rename(&making, &disk)
        .map_err(|why| format!("moving {} to {}: {why}", making.display(), disk.display()))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr51_the_users_disk_is_made_once_with_its_size_and_kept() {
        let folder = std::env::temp_dir().join(format!("dsa-kernel-disk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let bytes = prepare_data_disk(&folder, 2).unwrap();
        assert_eq!(bytes, 2 << 30);
        assert_eq!(fs::metadata(folder.join(DATA_FILE)).unwrap().len(), 2 << 30);
        assert!(!folder.join(format!("{DATA_FILE}.new")).exists());
        // A disk that is there keeps its size, whatever the setting says now.
        assert_eq!(prepare_data_disk(&folder, 8).unwrap(), 2 << 30);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn fr51_the_users_disk_is_beside_their_android_disk() {
        assert_eq!(
            user_disk_folder(Path::new(r"C:\Users\a\AppData\Local\DSA\data.vhdx")),
            PathBuf::from(r"C:\Users\a\AppData\Local\DSA\kernel-disk")
        );
    }
}
