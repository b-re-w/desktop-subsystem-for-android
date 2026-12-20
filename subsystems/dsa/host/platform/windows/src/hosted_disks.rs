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
//!   files: only what Android writes takes room on the host's disk. A user who ran Android in a
//!   VM has their data carried to it from the VM's disk at the first start ([`carry_vm_data`]).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsa_host_core::data_migration::{carry_once, Carry, VmData};
use dsa_host_core::direct_mapped_disk::{worker::CurrentImage, DirectMappedImages, Store};
use dsa_host_core::host_keys::Secret;
use dsa_host_core::hosted_boot::{
    data_disk_bytes, grown_data_bytes, DATA_FILE, DATA_JOURNAL_BYTES,
};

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
        Box::new(crate::background_thread::lower_this_thread),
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

/// Carries the Android data of the VM's user disk `vm_disk` to the user's disk in `folder`, when
/// the kernel has no disk there yet and the data was not carried before
/// (`dsa_host_core::data_migration`). The disk is made as large as its volume of `volume_bytes`
/// (`data_disk_bytes`), or as the VM's data needs; `image_major` is the Android of the image
/// about to boot. `key` gives the data disk's key, and is asked only when there is something to
/// carry.
pub fn carry_vm_data(
    vm_disk: &Path,
    folder: &Path,
    (size_gb, volume_bytes): (u32, u64),
    image_major: Option<u32>,
    key: impl FnOnce() -> Result<Secret, String>,
) -> Result<Carry, String> {
    carry_once(
        &VmData {
            vm_disk,
            folder,
            disk_bytes: data_disk_bytes(size_gb, volume_bytes),
            image_major,
            journal_bytes: DATA_JOURNAL_BYTES,
        },
        open_vm_disk,
        key,
        crate::sparse_file::make_sparse,
    )
}

/// `ERROR_SHARING_VIOLATION`: another handle of the file has access this open does not share.
const SHARING_VIOLATION: i32 = 32;
/// `FILE_SHARE_READ` alone: others may read the file while it is open, and nobody may write it.
const SHARE_READ_ONLY: u32 = 1;

/// Opens the VM's user disk `path` to read, refusing it while anything else may write it (a VM
/// still attached to it, or a tool changing it): a copy made while it changes would not be the
/// user's data.
pub fn open_vm_disk(path: &Path) -> Result<fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_ONLY)
        .open(path)
        .map_err(|why| match why.raw_os_error() {
            Some(SHARING_VIOLATION) => format!(
                "{} is in use by another program (a VM still attached to it, or a tool writing \
                 it), so Android's data on it cannot be carried to the kernel's disk; close that \
                 program and start Android again",
                path.display()
            ),
            _ => format!("opening {}: {why}", path.display()),
        })
}

/// The user's disk in `folder`, made when there is none yet as a sparse file as large as its
/// volume of `volume_bytes` (`data_disk_bytes`, at least `size_gb` GiB), and grown to the volume
/// when the volume is larger than it now, with the folder of what `/data`'s files hold beside
/// it (empty for a new disk); the setting does not grow a disk that is there; returns its size in bytes, which the kernel's partition list
/// follows. The kernel reads the size at each start, which is when a larger volume is used.
pub fn prepare_data_disk(folder: &Path, size_gb: u32, volume_bytes: u64) -> Result<u64, String> {
    let disk = folder.join(DATA_FILE);
    match fs::metadata(&disk) {
        Ok(found) => {
            dsa_host_core::hosted_boot::prepare_contents(folder, false)?;
            let Some(bytes) = grown_data_bytes(found.len(), volume_bytes) else {
                return Ok(found.len());
            };
            // The file is sparse since it was made: what it grows by takes no room, and reads
            // as pages never written, which the kernel reads as zeros.
            fs::OpenOptions::new()
                .write(true)
                .open(&disk)
                .and_then(|file| file.set_len(bytes))
                .map_err(|why| format!("growing {}: {why}", disk.display()))?;
            return Ok(bytes);
        }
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
    crate::sparse_file::make_sparse(&making)?;
    let bytes = data_disk_bytes(size_gb, volume_bytes);
    fs::OpenOptions::new()
        .write(true)
        .open(&making)
        .and_then(|file| file.set_len(bytes))
        .map_err(|why| format!("sizing {}: {why}", making.display()))?;
    // Its files' bytes are none yet: an earlier disk's go first.
    dsa_host_core::hosted_boot::prepare_contents(folder, true)?;
    fs::rename(&making, &disk)
        .map_err(|why| format!("moving {} to {}: {why}", making.display(), disk.display()))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::hosted_boot::new_data_bytes;

    #[test]
    fn fr51_the_users_disk_is_made_once_with_its_size_and_kept() {
        let folder = std::env::temp_dir().join(format!("dsa-kernel-disk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let bytes = prepare_data_disk(&folder, 2, 0).unwrap();
        assert_eq!(bytes, 2 << 30);
        assert_eq!(fs::metadata(folder.join(DATA_FILE)).unwrap().len(), 2 << 30);
        assert!(!folder.join(format!("{DATA_FILE}.new")).exists());
        // The kernel's /data finds the folder its files' bytes go to.
        assert!(folder
            .join(dsa_host_core::hosted_boot::CONTENTS_FOLDER)
            .is_dir());
        // A disk that is there keeps its size, whatever the setting says now.
        assert_eq!(prepare_data_disk(&folder, 8, 0).unwrap(), 2 << 30);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn nfr9_the_users_disk_is_made_and_grown_as_large_as_its_volume() {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
        let folder = scratch("volume");
        // A disk as large as the volume, which takes no room for it.
        assert_eq!(prepare_data_disk(&folder, 0, 100 << 30).unwrap(), 100 << 30);
        let made = fs::metadata(folder.join(DATA_FILE)).unwrap();
        assert_eq!(made.len(), 100 << 30);
        assert_ne!(made.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE, 0);
        // The volume grew: so does the disk, at the next start, and still sparse.
        assert_eq!(prepare_data_disk(&folder, 0, 150 << 30).unwrap(), 150 << 30);
        let grown = fs::metadata(folder.join(DATA_FILE)).unwrap();
        assert_eq!(grown.len(), 150 << 30);
        assert_ne!(grown.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE, 0);
        // A smaller volume never shrinks it.
        assert_eq!(prepare_data_disk(&folder, 0, 120 << 30).unwrap(), 150 << 30);
        fs::remove_dir_all(&folder).unwrap();
    }

    /// A folder of its own for one test, empty.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsa-carry-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A VM's user disk as a VHDX: a partition table naming `metadata` (64 KiB at 1 MiB) and
    /// `userdata` (1 MiB at 2 MiB), and in `userdata` an empty ext4 of 256 blocks of 4 KiB, whose
    /// superblock and group descriptor are the two pages written: the carry reads it to split
    /// what its files hold into host files.
    fn vm_disk() -> Vec<u8> {
        const MIB: usize = 1 << 20;
        let mut disk = vec![0u8; 4 * MIB];
        disk[512..520].copy_from_slice(b"EFI PART");
        disk[512 + 72..512 + 80].copy_from_slice(&2u64.to_le_bytes());
        disk[512 + 80..512 + 84].copy_from_slice(&128u32.to_le_bytes());
        disk[512 + 84..512 + 88].copy_from_slice(&128u32.to_le_bytes());
        for (i, (name, at, len)) in [("metadata", MIB, MIB / 16), ("userdata", 2 * MIB, MIB)]
            .into_iter()
            .enumerate()
        {
            let entry = 1024 + i * 128;
            disk[entry] = 1;
            disk[entry + 32..entry + 40].copy_from_slice(&(at as u64 / 512).to_le_bytes());
            let last = (at + len) as u64 / 512 - 1;
            disk[entry + 40..entry + 48].copy_from_slice(&last.to_le_bytes());
            for (j, unit) in name.encode_utf16().enumerate() {
                disk[entry + 56 + j * 2..entry + 58 + j * 2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        let put = |disk: &mut [u8], at: usize, v: u32| {
            disk[2 * MIB + at..2 * MIB + at + 4].copy_from_slice(&v.to_le_bytes())
        };
        // The superblock: 256 blocks of 4 KiB in one group of 64 inodes of 256 bytes, clean.
        for (at, v) in [
            (0x00, 64),
            (0x04, 256),
            (0x18, 2),
            (0x20, 32768),
            (0x28, 64),
        ] {
            put(&mut disk, 1024 + at, v);
        }
        disk[2 * MIB + 1024 + 0x38..2 * MIB + 1024 + 0x3A]
            .copy_from_slice(&0xEF53u16.to_le_bytes());
        disk[2 * MIB + 1024 + 0x3A] = 1;
        put(&mut disk, 1024 + 0x4C, 1);
        put(&mut disk, 1024 + 0x54, 11);
        disk[2 * MIB + 1024 + 0x58..2 * MIB + 1024 + 0x5A].copy_from_slice(&256u16.to_le_bytes());
        // The group's descriptor: its bitmaps in blocks 2 and 3, its inode table from 4.
        for (at, v) in [(0x00, 2), (0x04, 3), (0x08, 4)] {
            put(&mut disk, 4096 + at, v);
        }
        dsa_host_core::vhdx::test_image::vhdx_like_qemu_img(&disk, MIB)
    }

    #[test]
    fn fr51_a_vm_users_data_is_carried_only_when_the_kernel_has_no_disk() {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
        let dir = scratch("absent");
        let vm = dir.join("data.vhdx");
        fs::write(&vm, vm_disk()).unwrap();
        let folder = user_disk_folder(&vm);
        let key = || Ok(Secret::from_bytes([3; 32]));
        let Carry::Carried(carried) = carry_vm_data(&vm, &folder, (0, 0), None, key).unwrap()
        else {
            panic!("the VM's data was not carried");
        };
        assert_eq!(carried.written, 2 * 4096);
        let made = fs::metadata(folder.join(DATA_FILE)).unwrap();
        assert_eq!(made.len(), new_data_bytes(0));
        assert_ne!(made.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE, 0);
        // The kernel's disk is there now: nothing is carried, and no key is asked for.
        let never = || -> Result<Secret, String> { panic!("the key was asked for") };
        assert_eq!(
            carry_vm_data(&vm, &folder, (0, 0), None, never).unwrap(),
            Carry::NotNeeded
        );
        // prepare_data_disk keeps the carried disk.
        assert_eq!(prepare_data_disk(&folder, 8, 0).unwrap(), new_data_bytes(0));
        fs::remove_dir_all(&dir).unwrap();

        // A kernel disk made before (or by a user without a VM's data): the VM's disk is not
        // even opened.
        let dir = scratch("present");
        let vm = dir.join("data.vhdx");
        fs::write(&vm, b"not a VHDX").unwrap();
        let folder = user_disk_folder(&vm);
        prepare_data_disk(&folder, 1, 0).unwrap();
        assert_eq!(
            carry_vm_data(&vm, &folder, (0, 0), None, never).unwrap(),
            Carry::NotNeeded
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fr51_a_vm_disk_something_writes_is_not_carried() {
        let dir = scratch("in-use");
        let vm = dir.join("data.vhdx");
        fs::write(&vm, vm_disk()).unwrap();
        // A writer holds the disk, as a VM attached to it does.
        let writer = fs::OpenOptions::new().write(true).open(&vm).unwrap();
        let folder = user_disk_folder(&vm);
        let why = carry_vm_data(&vm, &folder, (0, 0), None, || {
            Ok(Secret::from_bytes([3; 32]))
        })
        .unwrap_err();
        assert!(why.contains("in use"), "{why}");
        assert!(!folder.join(DATA_FILE).exists());
        drop(writer);
        assert!(matches!(
            carry_vm_data(&vm, &folder, (0, 0), None, || Ok(Secret::from_bytes(
                [3; 32]
            )))
            .unwrap(),
            Carry::Carried(_)
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fr51_the_users_disk_is_beside_their_android_disk() {
        assert_eq!(
            user_disk_folder(Path::new(r"C:\Users\a\AppData\Local\DSA\data.vhdx")),
            PathBuf::from(r"C:\Users\a\AppData\Local\DSA\kernel-disk")
        );
    }
}
