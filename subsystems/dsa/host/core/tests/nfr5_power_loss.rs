//! What must outlive a loss of power is on the disk, with its name, before it counts as kept.
//!
//! No test can cut the power. What it can see is that the flush of a name opens the folder to read
//! it, and nothing else of these writes does: in a folder that can be written and not listed, what
//! waits for the disk reports that it could not, and what does not wait reports that all is well.
#![cfg(unix)]

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use dsa_host_core::addon_disk::{Addon, AddonDisk, Format};
use dsa_host_core::backup::crypto::BackupKey;
use dsa_host_core::backup::store::{Folder, DATA};
use dsa_host_core::direct_mapped_disk::{Ready, Store};
use dsa_host_core::host_keys::{write_replacing, Secret};
use dsa_host_core::kernel_boot::{prepare_data_disk, sparse_already};
use dsa_host_core::update::policy::InstalledImage;
use dsa_host_core::update::store::ImageStore;

fn scratch(name: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("power-loss-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

/// Runs `act` while `folder` can be written and not listed. `None` for an administrator, who lists
/// every folder.
fn unlisted<T>(folder: &Path, act: impl FnOnce() -> T) -> Option<T> {
    fs::set_permissions(folder, Permissions::from_mode(0o300)).unwrap();
    let done = fs::read_dir(folder).is_err().then(act);
    fs::set_permissions(folder, Permissions::from_mode(0o700)).unwrap();
    done
}

#[test]
fn nfr5_a_key_is_kept_only_once_its_name_is_on_the_disk() {
    let root = scratch("key");
    let key = root.join("key");
    if let Some(kept) = unlisted(&root, || write_replacing(&key, b"key")) {
        assert!(kept.is_err());
    }
    write_replacing(&key, b"key").unwrap();
    assert_eq!(fs::read(&key).unwrap(), b"key");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nfr5_a_backup_names_a_file_only_once_the_file_is_on_the_disk() {
    let root = scratch("backup");
    let key = BackupKey::new(&Secret::from_bytes([7; 32]));
    let backup = Folder::open(&root, key, "PC").unwrap();
    if let Some(kept) = unlisted(&root.join(DATA), || backup.write_file(b"app data").is_ok()) {
        assert!(!kept);
    }
    let entry = backup.write_file(b"app data").unwrap();
    assert_eq!(backup.read_file(&entry).unwrap(), b"app data");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nfr5_an_images_own_disk_goes_only_once_the_note_of_the_other_is_on_the_disk() {
    let root = scratch("image");
    let (copies, image) = (root.join("copies"), root.join("image"));
    fs::create_dir_all(&copies).unwrap();
    fs::create_dir_all(&image).unwrap();
    let own = image.join("system.img");
    fs::write(&own, b"compressed").unwrap();
    let store = Store::raw(&copies);
    let ready = Ready {
        path: store.path("16.0.1"),
        disk_bytes: 4,
        super_bytes: 4,
    };
    fs::write(&ready.path, b"disk").unwrap();
    fs::write(
        copies.join("16.0.1.img.json"),
        r#"{"disk": {"format": 1, "bytes": 4, "sha256": "", "super_bytes": 4},
            "file_bytes": 4, "modified_ns": 0}"#,
    )
    .unwrap();
    for folder in [&image, &copies] {
        if let Some(kept) = unlisted(folder, || store.keep_only("16.0.1", &image, &ready)) {
            assert!(kept.is_err());
            assert!(
                own.is_file(),
                "the disk stays while its successor may be lost"
            );
        }
    }
    assert_eq!(store.keep_only("16.0.1", &image, &ready), Ok(10));
    assert!(!own.exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nfr5_the_image_to_start_is_recorded_only_once_the_record_is_on_the_disk() {
    let root = scratch("store");
    let first = InstalledImage {
        version: "16.0.1".into(),
        android_major: 16,
        build: 7,
    };
    if let Some(opened) = unlisted(&root, || ImageStore::open(&root, &first).is_ok()) {
        assert!(!opened);
    }
    ImageStore::open(&root, &first).unwrap();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nfr5_an_addon_is_installed_only_once_its_disk_is_on_the_disk() {
    let root = scratch("addon");
    let disk = AddonDisk::new(root.join("addons.img"), Format::Raw);
    let mut image = Vec::new();
    let mut tree = dsa_host_core::erofs::Builder::new();
    tree.file("a", 0o644, b"addon".to_vec()).unwrap();
    tree.write(&mut image).unwrap();
    let install = || disk.install(Addon::Gapps, image.len() as u64, None, &mut &image[..]);
    if let Some(installed) = unlisted(&root, install) {
        assert!(installed.is_err());
    }
    install().unwrap();
    assert_eq!(disk.contents(), [Addon::Gapps]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nfr5_a_new_users_disk_is_ready_only_once_its_name_is_on_the_disk() {
    let root = scratch("disk");
    let make = || prepare_data_disk(&root, 2, 0, sparse_already);
    if let Some(made) = unlisted(&root, make) {
        assert!(made.is_err());
    }
    assert_eq!(make(), Ok(2 << 30));
    let _ = fs::remove_dir_all(&root);
}
