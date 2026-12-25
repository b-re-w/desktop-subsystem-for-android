//! Resetting a user's Android data on Windows: the kernel's disk of their data is replaced by an
//! empty one.
//!
//! The disk is `data.img` in the user's disk folder, beside their old disk of a VM (their
//! profile's `DSA` folder, or the configuration's `data_dir`), as [`HostConfig::user_guest`]
//! finds it through the paths module. The empty disk is made the way a new user's is, and
//! Android makes its file system at the next start. The image store, the system disks and the settings folder are
//! not touched. The disk and the folder beside it that holds what `/data`'s files hold are erased
//! first; the next start makes them anew.

use std::path::{Path, PathBuf};

use dsa_host_core::data_reset::{TemplateDataDisk, UserDataReset};
use dsa_host_core::hosted_boot::{DATA_FILE, DATA_SPARE_FILE, VERSION_EXTENSION};

use crate::host_config::{HostConfig, UserGuest};
use crate::hosted_disks::{prepare_data_disk, user_disk_folder};
use dsx_files::held_folder::{HeldFolder, Reach};
use dsx_files::user_rights::Rights;
use windows_sys::Win32::Storage::FileSystem::{FILE_DELETE_CHILD, READ_CONTROL};

/// The data reset of the service. A disk in the user's own folder is reset with the user's own
/// rights, that folder held and each file checked first (see `crate::safe_fs`).
pub fn windows_data_reset(config: HostConfig) -> GuardedReset {
    GuardedReset {
        config: config.clone(),
        reset: template_reset(config),
    }
}

/// [`TemplateDataDisk`], run while the folders of a disk in the user's own folder are held.
pub struct GuardedReset {
    config: HostConfig,
    reset: TemplateDataDisk,
}

/// The user's disk of the kernel, in the folder beside their VM's disk `android_disk`.
fn kernel_disk(android_disk: &Path) -> PathBuf {
    user_disk_folder(android_disk).join(DATA_FILE)
}

impl UserDataReset for GuardedReset {
    fn replace_disk(&self, user: &str) -> Result<(), String> {
        let guest = self.config.user_guest(user).map_err(|e| e.to_string())?;
        self.replace_disk_of(user, &guest)
    }
}

impl GuardedReset {
    /// Replaces the disk of `guest`, the Android of `user`, with the user's own rights where it
    /// is in their folder.
    fn replace_disk_of(&self, user: &str, guest: &UserGuest) -> Result<(), String> {
        if guest.disk_in_profile {
            crate::safe_fs::as_user(user, || self.replace(user, guest))
                // They ask without a session of their own, as with runas.
                .unwrap_or_else(|_| self.erase_held(user, guest))
        } else {
            self.replace(user, guest)
        }
    }

    /// Erases the disk of `guest`, the Android of `user`, who is signed in to no session, in
    /// held folders and only where that user may remove it themselves. Their next start makes a
    /// new disk, as for a new user.
    fn erase_held(&self, user: &str, guest: &UserGuest) -> Result<(), String> {
        let folder = user_disk_folder(&guest.android_disk);
        let Some(held) = HeldFolder::open(&folder, reach_of(user, &guest.android_disk))? else {
            return Ok(());
        };
        if !Rights::of(user)?.allow(&held.itself(READ_CONTROL)?, FILE_DELETE_CHILD)? {
            return Err(format!(
                "{user} may not erase what is in {}",
                folder.display()
            ));
        }
        for name in dsa_host_core::hosted_boot::names_of_user_data() {
            held.remove(&name)?;
        }
        Ok(())
    }

    /// Replaces the disk of `guest`, the Android of `user`, with the rights this thread has.
    fn replace(&self, user: &str, guest: &UserGuest) -> Result<(), String> {
        let disk = kernel_disk(&guest.android_disk);
        let folder = user_disk_folder(&guest.android_disk);
        let _guard = match guest
            .android_disk
            .parent()
            .filter(|_| guest.disk_in_profile)
        {
            Some(root) => {
                // A user who never started Android on the kernel has no folder for its disk yet.
                let mut guards = crate::safe_fs::make_below(root, &folder)?;
                let aside = |path: &Path| {
                    let mut name = path.as_os_str().to_os_string();
                    name.push(".before-reset");
                    PathBuf::from(name)
                };
                let version = disk.with_extension(VERSION_EXTENSION);
                let files = [
                    disk.clone(),
                    version.clone(),
                    aside(&disk),
                    aside(&version),
                    folder.join(DATA_SPARE_FILE),
                    folder.join(format!("{DATA_FILE}.new")),
                ];
                let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
                guards.extend(crate::safe_fs::guard_files(root, &files)?);
                guards
            }
            None => Vec::new(),
        };
        if folder.is_dir() {
            dsa_host_core::hosted_boot::erase_user_disk(&folder)?;
        }
        self.reset.replace_disk(user)
    }
}

/// How far the path of `disk`, a disk in the folder of the user `sid`, may lead: to a share only
/// when an administrator chose the folder of every user there.
fn reach_of(sid: &str, disk: &Path) -> Reach {
    let chosen = crate::paths::UserDataLocation::recorded().is_ok_and(|location| {
        location.users_dir().is_some()
            && location
                .root_with(sid, &|_| Err(String::new()))
                .is_ok_and(|root| Some(root.dir()) == disk.parent())
    });
    match chosen {
        true => Reach::Shares,
        false => Reach::ThisComputer,
    }
}

fn template_reset(config: HostConfig) -> TemplateDataDisk {
    let finder = config.clone();
    let size_gb = config.data_disk_size_gb;
    TemplateDataDisk::new(
        Box::new(move |sid: &str| {
            finder
                .user_guest(sid)
                .map(|guest| kernel_disk(&guest.android_disk))
                .map_err(|e| e.to_string())
        }),
        Box::new(move |disk: &Path| {
            let folder = disk
                .parent()
                .ok_or_else(|| format!("{} has no folder", disk.display()))?;
            // A user who never started Android on the kernel has no folder yet, and the
            // volume's size is read through it.
            std::fs::create_dir_all(folder)
                .map_err(|why| format!("creating {}: {why}", folder.display()))?;
            let volume = crate::sparse_file::volume_bytes(disk)?;
            prepare_data_disk(folder, size_gb, volume).map(|_| ())
        }),
    )
    .with_beside(VERSION_EXTENSION)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::hosted_boot::data_disk_bytes;
    use std::fs;

    const SID: &str = "S-1-5-21-1-2-3-1001";

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dsa-data-reset-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config(data_dir: &Path) -> HostConfig {
        let json = serde_json::json!({
            "kernel": "C:\\Program Files\\DSA\\kernel\\vmlinux",
            "system_image": "C:\\Program Files\\DSA\\images\\16.0.2\\system.vhdx",
            "data_dir": data_dir,
            // Smaller than the volume, which a new disk is as large as.
            "data_disk_size_gb": 1,
        });
        HostConfig::parse(&json.to_string()).unwrap()
    }

    #[test]
    fn fr31_a_reset_empties_the_kernels_disk_and_leaves_the_vms_disk() {
        let dir = scratch("kernel");
        let config = config(&dir);
        let guest = config.user_guest(SID).unwrap();
        let folder = user_disk_folder(&guest.android_disk);
        fs::create_dir_all(&folder).unwrap();
        let disk = folder.join(DATA_FILE);
        fs::write(&disk, b"the user's apps and data").unwrap();
        fs::write(disk.with_extension(VERSION_EXTENSION), "16.0.2").unwrap();
        // The VM's disk, which the kernel's Android has nothing to do with.
        fs::write(&guest.android_disk, b"a VM's disk").unwrap();

        windows_data_reset(config.clone())
            .replace_disk(SID)
            .unwrap();

        let volume = crate::sparse_file::volume_bytes(&disk).unwrap();
        assert_eq!(
            fs::metadata(&disk).unwrap().len(),
            data_disk_bytes(1, volume)
        );
        // The old bytes were at the start; the rest of the sparse disk is as large as the volume.
        let mut start = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(fs::File::open(&disk).unwrap(), 1 << 20),
            &mut start,
        )
        .unwrap();
        assert!(start.iter().all(|byte| *byte == 0));
        assert!(!disk.with_extension(VERSION_EXTENSION).exists());
        assert!(!folder.join(format!("{DATA_FILE}.before-reset")).exists());
        // The VM's disk is left as it is.
        assert_eq!(fs::read(&guest.android_disk).unwrap(), b"a VM's disk");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `config`'s Android of this user, as one whose disk is in the user's own folder.
    fn in_own_folder(config: &HostConfig, sid: &str) -> UserGuest {
        let mut guest = config.user_guest(sid).unwrap();
        fs::create_dir_all(guest.android_disk.parent().unwrap()).unwrap();
        guest.disk_in_profile = true;
        guest
    }

    #[test]
    fn fr31_a_disk_in_the_users_folder_is_reset_before_and_after_its_first_start() {
        let me = crate::pipe::current_user_sid().unwrap();
        let dir = scratch("own");
        let config = config(&dir);
        let guest = in_own_folder(&config, &me);
        let folder = user_disk_folder(&guest.android_disk);
        let reset = windows_data_reset(config);
        for old in [None, Some("the user's apps and data")] {
            if let Some(old) = old {
                fs::write(folder.join(DATA_FILE), old).unwrap();
            }
            reset.replace_disk_of(&me, &guest).unwrap();
            let mut start = [1u8; 16];
            let mut disk = fs::File::open(folder.join(DATA_FILE)).unwrap();
            std::io::Read::read_exact(&mut disk, &mut start).unwrap();
            assert_eq!(start, [0u8; 16]);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nfr5_a_reset_leaves_what_a_link_in_the_users_folder_leads_to() {
        let me = crate::pipe::current_user_sid().unwrap();
        let dir = scratch("link");
        let config = config(&dir);
        let guest = in_own_folder(&config, &me);
        let other = dir.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join(DATA_FILE), b"another's").unwrap();
        let link = user_disk_folder(&guest.android_disk);
        let made = std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&link)
            .arg(&other)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let why = windows_data_reset(config)
            .replace_disk_of(&me, &guest)
            .unwrap_err();
        assert!(why.contains("link to somewhere else"), "{why}");
        assert_eq!(fs::read(other.join(DATA_FILE)).unwrap(), b"another's");
        assert_eq!(fs::read_dir(&other).unwrap().count(), 1);
        fs::remove_dir(&link).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nfr5_a_user_who_is_not_signed_in_erases_only_what_they_may_remove() {
        let dir = scratch("away");
        let config = config(&dir);
        let guest = in_own_folder(&config, SID);
        let folder = user_disk_folder(&guest.android_disk);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(DATA_FILE), b"the user's").unwrap();
        let why = windows_data_reset(config)
            .replace_disk_of(SID, &guest)
            .unwrap_err();
        assert!(why.contains(SID), "{why}");
        assert_eq!(fs::read(folder.join(DATA_FILE)).unwrap(), b"the user's");
        // What they may remove themselves goes, and nothing else in the folder does.
        let me = crate::pipe::current_user_sid().unwrap();
        let reset = windows_data_reset(self::config(&dir));
        let contents = folder.join(dsa_host_core::hosted_boot::CONTENTS_FOLDER);
        fs::create_dir_all(&contents).unwrap();
        fs::write(contents.join("a"), b"the user's").unwrap();
        fs::write(folder.join("theirs.txt"), b"kept").unwrap();
        reset.erase_held(&me, &guest).unwrap();
        assert!(!folder.join(DATA_FILE).exists() && !contents.exists());
        assert_eq!(fs::read(folder.join("theirs.txt")).unwrap(), b"kept");
        reset.erase_held(&me, &guest).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fr31_a_reset_before_the_first_start_on_the_kernel_makes_its_empty_disk() {
        let dir = scratch("first");
        let config = config(&dir);
        let guest = config.user_guest(SID).unwrap();
        fs::create_dir_all(guest.android_disk.parent().unwrap()).unwrap();
        fs::write(&guest.android_disk, b"a VM's disk").unwrap();

        windows_data_reset(config.clone())
            .replace_disk(SID)
            .unwrap();

        let disk = kernel_disk(&guest.android_disk);
        let volume = crate::sparse_file::volume_bytes(&disk).unwrap();
        assert_eq!(
            fs::metadata(&disk).unwrap().len(),
            data_disk_bytes(1, volume)
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
