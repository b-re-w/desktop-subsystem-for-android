//! What only Android's VM used, which releases that ran Android in a VM left on the computer.
//!
//! The user's are removed as their Android is set up for the first time since the service started,
//! with their own rights: their folders are theirs, and a link in one must not lead the service's
//! removing anywhere. The machine's are removed as the service starts. A user's disk of the VM
//! (`data.img`, or the `data.qcow2` of an earlier release, and the notes of the image they were
//! made for) is not among them: it holds their data, and this version neither reads nor removes it.

use std::path::{Path, PathBuf};

use crate::service::UserFiles;

/// The files of one user only their VM used: its pstore and zram backing disks, crosvm's log and
/// the one before it, and in the folder of temporary files the sockets of crosvm and of passt, the
/// empty folder crosvm's sandbox showed its devices, and the initrds of starts that were cut
/// short, which carry the secret of their boot.
///
/// Looks into the user's folder of temporary files, so it runs with the user's rights.
pub(crate) fn of_user(files: &UserFiles) -> Vec<PathBuf> {
    let log = files.console_log.with_file_name("crosvm.log");
    let mut paths = vec![
        files.pstore_disk.clone(),
        files.zram_disk.clone(),
        dsa_host_core::console_log::old_copy_path(&log),
        log,
        files.run_dir.join("crosvm.sock"),
        files.run_dir.join("passt.sock"),
        files.run_dir.join("sandbox"),
    ];
    if let Ok(entries) = std::fs::read_dir(&files.run_dir) {
        paths.extend(entries.flatten().filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            (name.starts_with("boot-") && name.ends_with(".initrd")).then(|| entry.path())
        }));
    }
    paths
}

/// What only the VM used in the update store in `images_dir`: the raw copy of each image's system
/// disk, with the record of its check. An image whose only system disk is the raw one keeps it.
pub fn of_machine(images_dir: &Path) -> Vec<PathBuf> {
    let Ok(images) = std::fs::read_dir(images_dir.join("images")) else {
        return Vec::new();
    };
    images
        .flatten()
        .map(|image| image.path())
        .filter(|image| image.join("system.vhdx").is_file())
        .flat_map(|image| [image.join("system.img"), image.join("system.img.json")])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::user_disk;
    use dsa_host_core::vm_leftovers::remove;
    use dsa_host_unix::paths::{Layout, UnixHostPaths};
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsa-left-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fr15_an_upgrade_removes_what_only_the_vm_used_and_leaves_the_vms_disks_alone() {
        let home = scratch("user");
        let find_home = {
            let home = home.clone();
            Box::new(move |_: &str| Ok(home.clone()))
        };
        let paths = UnixHostPaths::new(Layout::Linux, home.join("machine"), find_home);
        let files = UserFiles::of(&paths, "uid:1000").unwrap();
        let root = files.pstore_disk.parent().unwrap().to_owned();
        for folder in [
            &files.run_dir.join("boot"),
            &files.run_dir.join("sandbox"),
            &files.kernel_disk,
            &files.console_log.parent().unwrap().to_owned(),
        ] {
            fs::create_dir_all(folder).unwrap();
        }
        // The user's data of the VM, in both forms a release kept it, with what is beside it.
        let theirs = ["data.img", "data.qcow2", "version", "image-version"];
        // And what the Android of today uses.
        let ours = [
            files.kernel_disk.join("data.img"),
            files.console_log.clone(),
            files.run_dir.join("boot").join("boot-1.initrd"),
            files.run_dir.join("monitors.json"),
        ];
        let stays: Vec<PathBuf> = (theirs.iter().map(|name| root.join(name)))
            .chain(ours)
            .collect();
        for path in &stays {
            fs::write(path, path.display().to_string()).unwrap();
        }
        let gone = [
            root.join("pstore.img"),
            root.join("zram-backing.img"),
            files.console_log.with_file_name("crosvm.log"),
            files.run_dir.join("crosvm.sock"),
            files.run_dir.join("passt.sock"),
            files.run_dir.join("boot-123.initrd"),
        ];
        for path in &gone {
            fs::write(path, "a VM's").unwrap();
        }

        let notes = remove(of_user(&files));
        assert_eq!(notes.len(), gone.len() + 1, "{notes:?}");
        assert!(!files.run_dir.join("sandbox").exists());
        for path in &gone {
            assert!(!path.exists(), "{}", path.display());
        }
        for path in &stays {
            let kept = fs::read_to_string(path).unwrap();
            assert_eq!(kept, path.display().to_string());
        }
        assert_eq!(user_disk(&root), root.join("data.qcow2"));
        assert!(remove(of_user(&files)).is_empty(), "a second start");
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn fr15_an_upgrade_removes_the_raw_copies_of_the_images_system_disks() {
        let store = scratch("machine");
        let image = |version: &str, files: &[&str]| {
            let dir = store.join("images").join(version);
            fs::create_dir_all(&dir).unwrap();
            for file in files {
                fs::write(dir.join(file), file).unwrap();
            }
            dir
        };
        let copied = image(
            "17.0.0-1",
            &["image.json", "system.vhdx", "system.img", "system.img.json"],
        );
        // Its raw disk is the image's own.
        let raw = image("17.0.0-2", &["image.json", "system.img"]);
        assert_eq!(remove(of_machine(&store)).len(), 2);
        assert!(!copied.join("system.img").exists() && !copied.join("system.img.json").exists());
        assert!(copied.join("system.vhdx").exists() && copied.join("image.json").exists());
        assert!(raw.join("system.img").exists());
        assert!(remove(of_machine(&store)).is_empty(), "a second start");
        fs::remove_dir_all(&store).unwrap();
    }
}
