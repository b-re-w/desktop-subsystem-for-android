//! What each start of a user's Android whose kernel is a program of the host boots, on every
//! host ([`crate::hosted_boot`] says what the disks hold and how the kernel is told of
//! them).
//!
//! The host checks the image as a bootloader does before it boots it ([`crate::verified_boot`]).
//! A host supplies how it makes a sparse file and how large the volume of the user's disk is;
//! everything else is the same on every host. One whose service runs as another account than the
//! user's also supplies how it uses the user's files as the user ([`HostedBoot::boot_as`]).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::addon_disk::{AddonDisk, AttachedAddons};
use crate::backup::FileAccess;
use crate::direct_mapped_disk::worker::DirectMappedImages;
use crate::file_write::sync_folder;
use crate::hosted_boot::{
    self, data_disk_bytes, grown_data_bytes, prepare_contents, ADDONS_FOLDER, DATA_FILE,
    DATA_SPARE_FILE, IMAGE_FOLDER, USER_FOLDER,
};
use crate::kernel_launch::KernelFolder;
use crate::verified_boot::{BootImage, CheckedBoot, MappedCopy, VerifiedBoot, Verifier};
use dsx_files::folder::set_length;

/// Makes the file at the path a sparse one, before it has a size: the host's own call.
pub type MakeSparse = fn(&Path) -> Result<(), String>;
/// How many bytes the volume has that holds, or will hold, the file at the path: the host's own call.
pub type VolumeBytes = fn(&Path) -> Result<u64, String>;

/// What one start boots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelImage {
    pub kernel: PathBuf,
    pub initrd: Option<PathBuf>,
    /// The kernel's command line, as checked, naming the disks.
    pub cmdline: String,
    pub version: String,
    /// The folders of the disks, which the container is let into.
    pub folders: Vec<KernelFolder>,
    /// What the bootconfig says of how the image was checked.
    pub bootconfig: String,
    /// The add-ons this start attaches, for the bootconfig of the user's choices
    /// ([`crate::bootconfig::for_boot`]).
    pub addons: AttachedAddons,
}

/// Where each start's image and disks come from.
pub struct HostedBoot {
    /// The user's name for their Android, which the log goes by.
    pub id: String,
    pub store: Option<Arc<crate::update::store::ImageStore>>,
    /// The image folder the configuration names, without an update store.
    pub configured: Option<PathBuf>,
    pub rules: crate::image_files::ImageRulesOwned,
    pub images: Arc<DirectMappedImages>,
    pub verifier: Verifier,
    /// The folder of the user's disk.
    pub user_disks: PathBuf,
    /// The disk of the add-ons the user installed, in a folder of its own.
    pub addon_disk: AddonDisk,
    pub data_disk_size_gb: u32,
    pub make_sparse: MakeSparse,
    pub volume_bytes: VolumeBytes,
}

impl HostedBoot {
    /// What the next start boots: the image current now, its checked copy of the system disk
    /// (made now if it is not yet), and the user's disk (made empty the first time).
    pub fn boot(&self) -> Result<KernelImage, String> {
        self.boot_as(None)
    }

    /// [`HostedBoot::boot`] with the user's disk made, grown and read by `as_user`, with the
    /// user's own rights, so its files are theirs and nothing in their folder leads this process
    /// anywhere they could not go. The image and the checks of it are this process's own.
    pub fn boot_as(&self, as_user: Option<&FileAccess>) -> Result<KernelImage, String> {
        let current = crate::update::current::current_image(
            self.store.as_deref(),
            self.configured.as_deref(),
        )?;
        let version = current
            .version
            .clone()
            .ok_or_else(|| format!("the image in {} names no version", current.dir.display()))?;
        let files = self.rules.read(&current.dir)?;
        let (copy, support) = self.images.boot_disk_made(&version, &current.dir)?;
        let system_disk = files
            .system_disk
            .clone()
            .unwrap_or_else(|| current.dir.join("system.vhdx"));
        // The host is the guest's bootloader: it checks the image's first files and the copy of
        // its system disk it is about to boot, and tells the guest how it was booted. An image
        // that fails is not booted.
        let image = BootImage {
            image_dir: &current.dir,
            kernel: &files.kernel,
            initrd: files.initrd.as_deref(),
            system_disk: &system_disk,
            mapped_copy: Some(MappedCopy {
                path: &copy.path,
                disk: &support.system_disk,
            }),
        };
        let remake = || self.images.remake(&version, &current.dir);
        let checked = self
            .verifier
            .verify_remaking(&image, &remake)
            .map_err(|why| {
                // When the image's one system disk is what is wrong, the image is downloaded again.
                match self.images.check_refused(&version, &current.dir) {
                    Some(lost) => crate::start_failure::not_verified(&lost),
                    None => why,
                }
            })?;
        let verified = match checked {
            CheckedBoot::AsGiven(verified) => verified,
            // The kernel reads nothing but the copy, so a copy that does not pass stops the start.
            CheckedBoot::OwnDisk { copy_problem, .. } => {
                self.images.give_up(&version, &copy_problem);
                return Err(copy_problem);
            }
        };
        eprintln!("{}: {}", self.id, verified.describe());
        let mut prepared = None;
        let mut prepare =
            || prepared = Some(self.prepare_user_disk(&version, current.android_major, &verified));
        match as_user {
            Some(as_user) => as_user(&mut prepare)?,
            None => prepare(),
        }
        let (data_bytes, bootconfig) =
            prepared.unwrap_or_else(|| Err("the user's disk was not prepared".to_owned()))?;
        let copy_name = copy
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{} has no name the kernel can read", copy.path.display()))?;
        let cmdline =
            hosted_boot::kernel_cmdline(&files.kernel_cmdline, &support, copy_name, data_bytes)?;
        let image_folder = copy
            .path
            .parent()
            .ok_or_else(|| format!("{} is in no folder", copy.path.display()))?
            .to_path_buf();
        let (addons, addons_folder, cmdline) = attach_addons(&self.addon_disk, cmdline)?;
        Ok(KernelImage {
            kernel: files.kernel,
            initrd: files.initrd,
            cmdline: crate::verified_boot::strip_cmdline(&cmdline),
            version,
            folders: [
                KernelFolder {
                    name: IMAGE_FOLDER,
                    path: image_folder,
                    writable: false,
                },
                KernelFolder {
                    name: USER_FOLDER,
                    path: self.user_disks.clone(),
                    writable: true,
                },
            ]
            .into_iter()
            .chain(addons_folder)
            .collect(),
            bootconfig,
            addons,
        })
    }

    /// Makes the user's disk ready for a boot of the image `version` of Android `major`, checked
    /// as `verified`, and returns its size in bytes and what the bootconfig says of the check.
    fn prepare_user_disk(
        &self,
        version: &str,
        major: Option<u32>,
        verified: &VerifiedBoot,
    ) -> Result<(u64, String), String> {
        let data_disk = self.user_disks.join(DATA_FILE);
        // The disk is as large as the volume it is on. The kernel takes its partition list from the
        // size it has now, and grows both with the volume while it runs.
        fs::create_dir_all(&self.user_disks)
            .map_err(|why| format!("creating {}: {why}", self.user_disks.display()))?;
        let volume_bytes = (self.volume_bytes)(&data_disk)?;
        let version_file = hosted_boot::version_file(&data_disk);
        if let Some(major) = major {
            // What the disk's files held goes with it.
            if crate::data_reset::erase_if_newer(&data_disk, &version_file, major)? {
                hosted_boot::erase_user_disk(&self.user_disks)?;
            }
        }
        let data_bytes = prepare_data_disk(
            &self.user_disks,
            self.data_disk_size_gb,
            volume_bytes,
            self.make_sparse,
        )?;
        if let Err(why) = fs::write(&version_file, version) {
            eprintln!("{}: recording {}: {why}", self.id, version_file.display());
        }
        let say = |line: &str| eprintln!("{}: {line}", self.id);
        Ok((data_bytes, verified.bootconfig_for_data(&data_disk, &say)))
    }
}

/// Readies the user's add-on disk for this start ([`AddonDisk::attach_to_kernel`]): what the
/// start attaches of it, the folder the kernel reads it from, and `cmdline` naming it. A disk
/// without add-ons is not attached, and the kernel is let into no folder for it.
fn attach_addons(
    disk: &AddonDisk,
    cmdline: String,
) -> Result<(AttachedAddons, Option<KernelFolder>, String), String> {
    let addons = disk.attach_to_kernel();
    if addons.addons.is_empty() {
        return Ok((addons, None, cmdline));
    }
    let path = disk.path();
    let (Some(folder), Some(file)) = (
        path.parent(),
        path.file_name().and_then(|name| name.to_str()),
    ) else {
        return Err(format!(
            "{} has no name the kernel can read",
            path.display()
        ));
    };
    let folder = KernelFolder {
        name: ADDONS_FOLDER,
        path: folder.to_path_buf(),
        writable: false,
    };
    Ok((
        addons,
        Some(folder),
        hosted_boot::with_addon_disk(&cmdline, file),
    ))
}

/// The user's disk in `folder`, made when there is none yet as a sparse file as large as its
/// volume of `volume_bytes` ([`data_disk_bytes`], at least `size_gb` GiB; `make_sparse` makes it
/// so), and grown to the volume when the volume is larger than it now, with the folder of what
/// `/data`'s files hold beside it (empty for a new disk). The setting does not grow a disk that
/// is there. Returns its size in bytes, which the kernel's partition list follows. The kernel
/// grows it further when the volume grows while it runs.
pub fn prepare_data_disk(
    folder: &Path,
    size_gb: u32,
    volume_bytes: u64,
    make_sparse: MakeSparse,
) -> Result<u64, String> {
    let disk = folder.join(DATA_FILE);
    match fs::metadata(&disk) {
        Ok(found) => {
            prepare_contents(folder, false)?;
            let Some(bytes) = grown_data_bytes(found.len(), volume_bytes) else {
                return Ok(found.len());
            };
            // The file is sparse since it was made: what it grows by takes no room, and reads
            // as pages never written, which the kernel reads as zeros.
            fs::OpenOptions::new()
                .write(true)
                .open(&disk)
                .and_then(|file| set_length(&file, bytes))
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
    make_sparse(&making)?;
    let bytes = data_disk_bytes(size_gb, volume_bytes);
    fs::OpenOptions::new()
        .write(true)
        .open(&making)
        .and_then(|file| set_length(&file, bytes))
        .map_err(|why| format!("sizing {}: {why}", making.display()))?;
    // Its files' bytes are none yet: an earlier disk's go first.
    prepare_contents(folder, true)?;
    // So do the parts of it that were kept beside it, which the kernel would take for this one's.
    let spare = folder.join(DATA_SPARE_FILE);
    match fs::remove_file(&spare) {
        Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("removing {}: {why}", spare.display()))
        }
        _ => {}
    }
    fs::rename(&making, &disk)
        .map_err(|why| format!("moving {} to {}: {why}", making.display(), disk.display()))?;
    // On the disk before Android writes to it: a start that finds no disk makes a new one, and the
    // folder of what its files hold goes with the old.
    sync_folder(folder).map_err(|why| format!("flushing {}: {why}", folder.display()))?;
    Ok(bytes)
}

/// A file system whose files are sparse as they are made (APFS, ext4): nothing to do.
pub fn sparse_already(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr32_a_start_gives_the_kernel_the_disk_of_the_add_ons_the_user_installed() {
        use crate::addon_disk::{Addon, Format};
        let folder =
            std::env::temp_dir().join(format!("dsa-kernel-boot-addons-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        for (format, name) in [(Format::Raw, "addons.img"), (Format::Vhd, "addons.vhd")] {
            let disk = AddonDisk::of_user(folder.join("addons").join(name), format);
            let line = || "hosted_disk=system=image/a.img init=/init".to_string();
            // No add-on: no disk, and no folder the kernel is let into.
            let (addons, none, cmdline) = attach_addons(&disk, line()).unwrap();
            assert_eq!(addons, AttachedAddons::default());
            assert_eq!(none, None);
            assert_eq!(cmdline, line());

            let mut tree = crate::erofs::Builder::new();
            tree.file("a.apk", 0o644, b"google".to_vec()).unwrap();
            let mut image = Vec::new();
            tree.write(&mut image).unwrap();
            disk.install(Addon::Gapps, image.len() as u64, None, &mut &image[..])
                .unwrap();
            let (addons, admitted, cmdline) = attach_addons(&disk, line()).unwrap();
            assert_eq!(
                addons,
                AttachedAddons {
                    addons: vec![Addon::Gapps],
                    mapped: true,
                }
            );
            assert_eq!(
                admitted,
                Some(KernelFolder {
                    name: "addons",
                    path: folder.join("addons"),
                    writable: false,
                })
            );
            assert_eq!(
                cmdline,
                format!("hosted_disk=addons=addons/{name} {}", line())
            );
            // The kernel finds the file by that name.
            assert!(folder.join("addons").join(name).is_file());
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn fr51_the_users_disk_is_made_once_with_its_size_and_kept() {
        let folder =
            std::env::temp_dir().join(format!("dsa-kernel-boot-disk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let bytes = prepare_data_disk(&folder, 2, 0, sparse_already).unwrap();
        assert_eq!(bytes, 2 << 30);
        assert_eq!(fs::metadata(folder.join(DATA_FILE)).unwrap().len(), 2 << 30);
        assert!(!folder.join(format!("{DATA_FILE}.new")).exists());
        // The kernel's /data finds the folder its files' bytes go to.
        assert!(folder.join(hosted_boot::CONTENTS_FOLDER).is_dir());
        // A disk that is there keeps its size, whatever the setting says now.
        assert_eq!(
            prepare_data_disk(&folder, 8, 0, sparse_already).unwrap(),
            2 << 30
        );
        // What the kernel keeps beside a disk stays with it, and never comes to a new one.
        let spare = folder.join(DATA_SPARE_FILE);
        fs::write(&spare, b"parts of the disk").unwrap();
        prepare_data_disk(&folder, 2, 0, sparse_already).unwrap();
        assert!(spare.is_file());
        fs::remove_file(folder.join(DATA_FILE)).unwrap();
        prepare_data_disk(&folder, 2, 0, sparse_already).unwrap();
        assert!(!spare.exists());
        fs::remove_dir_all(&folder).unwrap();
    }

    /// On Windows the platform's own call makes the file one with holes.
    #[cfg(unix)]
    #[test]
    fn nfr9_what_is_written_on_the_users_disk_takes_its_own_room_only() {
        use std::os::unix::fs::{FileExt, MetadataExt};
        const MIB: u64 = 1 << 20;
        let folder =
            std::env::temp_dir().join(format!("dsa-kernel-boot-room-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let bytes = prepare_data_disk(&folder, 2, 0, sparse_already).unwrap();
        let disk = fs::OpenOptions::new()
            .write(true)
            .open(folder.join(DATA_FILE))
            .unwrap();
        // Each on the disk before the next is written, as a file system writes them.
        for at in [0, MIB, 9 * MIB, 24 * MIB, bytes / 2, bytes - 8 * MIB] {
            disk.write_all_at(&[7; 4096], at).unwrap();
            disk.sync_all().unwrap();
        }
        let taken = disk.metadata().unwrap().blocks() * 512;
        assert!(taken <= MIB, "{taken} bytes of the disk for six pages");
        fs::remove_dir_all(&folder).unwrap();
    }
}
