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
use std::sync::{Arc, Mutex};

use crate::addon_disk::{AddonDisk, AttachedAddons};
use crate::backup::FileAccess;
use crate::direct_mapped_disk::coming::{is_in_pieces, Coming};
use crate::direct_mapped_disk::getting::Fetch;
use crate::direct_mapped_disk::worker::DirectMappedImages;
use crate::file_write::sync_folder;
use crate::hosted_boot::{
    self, data_disk_bytes, grown_data_bytes, prepare_contents, ADDONS_FOLDER, DATA_FILE,
    DATA_SPARE_FILE, IMAGE_FOLDER, USER_FOLDER,
};
use crate::kernel_launch::KernelFolder;
use crate::session::PrerequisiteChange;
use crate::update::current::{image_to_boot, CurrentImage};
use crate::verified_boot::{BootImage, ComingDisk, MappedCopy, VerifiedBoot, Verifier};
use dsx_files::folder::{set_length, Bringing};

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
    /// What brings the system disk, when that comes in pieces: the host offers it to the kernel's process
    /// ([`crate::kernel_shares::KernelSharing::bring`]). A start without that would read what is not there.
    pub coming: Option<ComingFile>,
}

/// A file of a kernel's folder whose content comes a piece at a time.
#[derive(Debug, Clone)]
pub struct ComingFile {
    /// The name of the folder, and the file's path in it.
    pub folder: &'static str,
    pub path: String,
    pub by: Arc<Bringing>,
}

impl PartialEq for ComingFile {
    fn eq(&self, other: &Self) -> bool {
        self.folder == other.folder && self.path == other.path && Arc::ptr_eq(&self.by, &other.by)
    }
}

impl Eq for ComingFile {}

/// Where each start's image and disks come from.
pub struct HostedBoot {
    /// The user's name for their Android, which the log goes by.
    pub id: String,
    /// The user's identifier on the host.
    pub host_user: String,
    /// The image of the start that is about to come, which [`HostedBoot::get_ready`] chose.
    pub next: Mutex<Option<CurrentImage>>,
    /// Where the user hears of the apps that wait for a part of the image.
    pub waiting: Arc<crate::notices::WaitingApps>,
    pub store: Option<Arc<crate::update::store::ImageStore>>,
    /// What this user's start was decided to boot, and where each boot says what it boots. It is
    /// the one their [`UpdatingAndroid`](crate::update::service::UpdatingAndroid) has.
    pub image_restart: Arc<crate::update::restart::ImageRestart>,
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
    /// What the next start boots: the image the store names now
    /// ([`ImageStore::start_image`](crate::update::store::ImageStore::start_image)), its checked
    /// copy of the system disk (made now if it is not yet), and the user's disk (made empty the
    /// first time).
    pub fn boot(&self) -> Result<KernelImage, String> {
        self.boot_as(None)
    }

    /// [`HostedBoot::boot`] with the user's disk made, grown and read by `as_user`, with the
    /// user's own rights, so its files are theirs and nothing in their folder leads this process
    /// anywhere they could not go. The image and the checks of it are this process's own.
    pub fn boot_as(&self, as_user: Option<&FileAccess>) -> Result<KernelImage, String> {
        // The image that this start waited for, unless it is gone since.
        let waited = self.next.lock().unwrap_or_else(|e| e.into_inner()).take();
        let current = match waited.filter(|image| image.dir.is_dir()) {
            Some(image) => image,
            None => self.image_for(as_user)?,
        };
        let version = current
            .version
            .clone()
            .ok_or_else(|| format!("the image in {} names no version", current.dir.display()))?;
        self.image_restart.launching(&version);
        if let Some(waiting) = &current.instead_of {
            eprintln!(
                "{}: booting Android {version}, as {waiting} has no copy of its system disk yet",
                self.id
            );
        }
        let files = self.rules.read(&current.dir)?;
        let mut coming = None;
        let (copy, support) = match is_in_pieces(&current.dir) {
            false => self.images.boot_disk_made(&version, &current.dir)?,
            true => {
                let (disk, support) =
                    (self.images).boot_disk_come(&version, &current.dir, &self.host_user)?;
                let log = self.images.log();
                self.waiting.follow(&disk.by, move |line| log(line));
                let ready = disk.ready.clone();
                coming = Some(disk);
                (ready, support)
            }
        };
        // The host is the guest's bootloader: it checks the image's first files and the copy of
        // its system disk it is about to boot, and tells the guest how it was booted. An image
        // that fails is not booted.
        let image = BootImage {
            image_dir: &current.dir,
            kernel: &files.kernel,
            initrd: files.initrd.as_deref(),
            system_disk: &files.system_disk,
            mapped_copy: coming.is_none().then_some(MappedCopy {
                path: &copy.path,
                disk: &support.system_disk,
            }),
            coming: coming.as_ref().map(|disk| ComingDisk {
                path: &disk.ready.path,
                published: &disk.published,
            }),
        };
        let remake = || self.images.remake(&version, &current.dir);
        let mut checked = self.verifier.verify_remaking(&image, &remake);
        if checked.is_err() && coming.as_ref().is_some_and(Coming::mend) {
            checked = self.verifier.verify_remaking(&image, &remake);
        }
        let verified = checked.map_err(|why| {
            if coming.is_some() {
                return why;
            }
            // When the image's one system disk is what is wrong, the image is downloaded again.
            match self.images.check_refused(&version, &current.dir) {
                Some(lost) => crate::start_failure::not_verified(&lost),
                None => why,
            }
        })?;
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
        let coming = coming.map(|disk| ComingFile {
            folder: IMAGE_FOLDER,
            path: format!("/{copy_name}"),
            by: disk.by,
        });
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
            coming,
        })
    }

    /// The image this start boots. The one before a new image stands in for it only while it can
    /// read the user's data: a new image of a newer Android that ran here has made that data its
    /// own, and then only the new image will do.
    /// Gets what the next start reads of its image, when that comes in pieces and not all is there. `changed` is
    /// said as it goes on. Whatever else is wrong with the image, the start itself says.
    pub fn get_ready(
        &self,
        as_user: Option<&FileAccess>,
        changed: PrerequisiteChange,
    ) -> Option<Fetch> {
        let image = self.image_for(as_user).ok()?;
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let image = next.insert(image);
        let version = image.version.as_deref()?;
        if !is_in_pieces(&image.dir) {
            return None;
        }
        (self.images).get_ready(version, &image.dir, &self.host_user, changed)
    }

    fn image_for(&self, as_user: Option<&FileAccess>) -> Result<CurrentImage, String> {
        let decided = self.image_restart.take_decided();
        let image = |decided: Option<&str>| {
            image_to_boot(self.store.as_deref(), self.configured.as_deref(), decided)
        };
        let found = image(decided.as_deref())?;
        let (Some(waiting), Some(major)) = (&found.instead_of, found.android_major) else {
            return Ok(found);
        };
        let version_file = hosted_boot::version_file(&self.user_disks.join(DATA_FILE));
        let mut held = None;
        let mut read = || held = crate::data_reset::held_major(&version_file);
        match as_user {
            Some(as_user) => as_user(&mut read)?,
            None => read(),
        }
        if held.is_some_and(|held| held > major) {
            return image(Some(waiting));
        }
        Ok(found)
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

    /// Knows no copy but the one of the image it names.
    struct OnlyCopy(&'static str);

    impl crate::update::store::StartCopies for OnlyCopy {
        fn is_there(&self, version: &str, _: &Path) -> bool {
            version == self.0
        }
        fn missing_room(&self, _: &str) -> Option<crate::direct_mapped_disk::MissingRoom> {
            None
        }
        fn try_again(&self, _: &str) {}
    }

    #[test]
    fn fr14_the_image_before_stands_in_only_while_it_can_read_the_users_data() {
        use crate::update::policy::InstalledImage;
        use crate::update::store::{ImageStore, StartCopies};
        let root =
            std::env::temp_dir().join(format!("dsa-kernel-boot-stand-in-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let image_of = |version: &str, android_major: u32, build: u64| {
            let dir = root.join("images").join(version);
            fs::create_dir_all(&dir).unwrap();
            // As make-image.py lays one out: a new image is only taken with the files it names.
            fs::write(dir.join("system.vhdx"), b"vhdxfile and the rest").unwrap();
            fs::write(dir.join("initrd.img"), b"a ramdisk").unwrap();
            let manifest = serde_json::json!({
                "version": version,
                "arch": crate::update::store::guest_arch(),
                "android_major": android_major,
                "build": build,
                "files": {"system.vhdx": {"size": 21}, "initrd.img": {"size": 9}},
                "direct_mapped": {"verified_partitions": ["odm"], "hosted_fstab_suffix": "dsa_hosted"},
            });
            fs::write(dir.join("image.json"), manifest.to_string()).unwrap();
            InstalledImage {
                version: version.into(),
                android_major,
                build,
            }
        };
        let (old, new) = (image_of("16.0.0-1", 16, 1), image_of("17.0.0-1", 17, 1));
        let store = ImageStore::open(&root, &old).unwrap();
        store
            .record_schema(&old.version, dsa_protocol::SCHEMA_HASH_HEX)
            .unwrap();
        assert!(store.adopt_bundled(&new).unwrap());
        let copies = Arc::new(OnlyCopy("16.0.0-1"));
        store.start_with(Arc::downgrade(&copies) as std::sync::Weak<dyn StartCopies>);
        let boot = HostedBoot {
            id: "test".into(),
            host_user: String::new(),
            next: Mutex::default(),
            waiting: Arc::default(),
            store: Some(Arc::new(store)),
            image_restart: Arc::default(),
            configured: None,
            rules: crate::image_files::ImageRulesOwned {
                kernel: PathBuf::new(),
                disk_extensions: Vec::new(),
                arch: None,
                extra_cmdline: String::new(),
            },
            images: DirectMappedImages::start(
                crate::direct_mapped_disk::Store::new(root.join("copies")),
                Box::new(|| None),
                Box::new(|| Ok(())),
                Arc::new(|_: &str| {}),
            ),
            verifier: Verifier::built_in(None),
            user_disks: root.join("user"),
            addon_disk: AddonDisk::of_user(root.join("addons.img"), crate::addon_disk::Format::Raw),
            data_disk_size_gb: 0,
            make_sparse: sparse_already,
            volume_bytes: |_| Ok(0),
        };
        fs::create_dir_all(&boot.user_disks).unwrap();
        let version_file = hosted_boot::version_file(&boot.user_disks.join(DATA_FILE));
        // The new image never ran on this user's data: the one before it stands in.
        fs::write(&version_file, &old.version).unwrap();
        let image = boot.image_for(None).unwrap();
        assert_eq!(image.version.as_deref(), Some("16.0.0-1"));
        assert_eq!(image.instead_of.as_deref(), Some("17.0.0-1"));
        // It did: Android 16 cannot read that data and must not get it, or it would be erased.
        fs::write(&version_file, &new.version).unwrap();
        let image = boot.image_for(None).unwrap();
        assert_eq!(image.version.as_deref(), Some("17.0.0-1"));
        assert_eq!(image.instead_of, None);
        boot.images.stop();
        fs::remove_dir_all(&root).unwrap();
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
