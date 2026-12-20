//! What only Android's VM used, which releases that ran Android in a VM left on the computer.
//!
//! Two events remove it, and nothing looks for it in between:
//!
//! - As the service starts, [`remove_machine_leftovers`] removes what those releases kept in
//!   the machine's DSA folder: the direct-mapped mode's copies of the system disk, the record of
//!   the graphics memory device having ended the VM's worker, and each user's pstore and zram
//!   backing disks. What is not there costs a look at the folder, once a start.
//! - The first time Android finishes booting on the data carried from a user's VM disk,
//!   [`retire_vm_disk`] removes that disk and what is recorded beside it
//!   (`dsa_host_core::data_migration::retire_vm_disk`). Until then the VM's disk is the only
//!   proof that the carried data was whole, so it stays.

use std::io;
use std::path::{Path, PathBuf};

use crate::paths::{is_sid, pstore_disk_beside, zram_disk_beside, MachineRoot};

/// The files of the machine's folder only Android's VM used: the record of the graphics memory
/// device having ended the VM's worker, and each user's pstore and zram backing disks.
pub fn machine_leftover_files(machine: &MachineRoot) -> Vec<PathBuf> {
    let mut files = vec![machine.graphics_device_crash()];
    if let Ok(entries) = std::fs::read_dir(machine.users()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_sid(&name) {
                files.push(machine.user_pstore_disk(&name));
                files.push(machine.user_zram_disk(&name));
            }
        }
    }
    files
}

/// Removes what only Android's VM used from the machine's DSA folder, which only SYSTEM and
/// Administrators write ([`machine_leftover_files`] and the direct-mapped mode's folder).
/// Returns a line for each thing removed, and for each that stays and why.
pub fn remove_machine_leftovers(machine: &MachineRoot) -> Vec<String> {
    let mut notes = Vec::new();
    for file in machine_leftover_files(machine) {
        match std::fs::remove_file(&file) {
            Ok(()) => notes.push(format!(
                "removed {}, which only Android's VM used",
                file.display()
            )),
            Err(why) if why.kind() == io::ErrorKind::NotFound => {}
            Err(why) => notes.push(format!(
                "{}, which only Android's VM used, stays until the next start: {why}",
                file.display()
            )),
        }
    }
    let direct_mapped = machine.direct_mapped();
    match std::fs::remove_dir_all(&direct_mapped) {
        Ok(()) => notes.push(format!(
            "removed {}, which only Android's VM used",
            direct_mapped.display()
        )),
        Err(why) if why.kind() == io::ErrorKind::NotFound => {}
        Err(why) => notes.push(format!(
            "{}, which only Android's VM used, stays until the next start: {why}",
            direct_mapped.display()
        )),
    }
    notes
}

/// The files beside a VM's disk `vm_disk` kept in a folder only the service writes (a
/// configured `data_dir`) that only the VM used: its pstore and zram backing disks.
pub fn leftovers_beside(vm_disk: &Path) -> [PathBuf; 2] {
    [pstore_disk_beside(vm_disk), zram_disk_beside(vm_disk)]
}

/// Removes the VM's disk `vm_disk` of the user whose DSA folder is `root` (the folder they may
/// change, held while the files go) and what is recorded beside it, once Android has finished
/// booting on the data carried from it (`dsa_host_core::data_migration::retire_vm_disk`). Each
/// file is checked to be a plain file with one name and removed through the handle that checked
/// it. `root` is `None` for a disk in a folder only the service writes. Returns the lines to log.
#[cfg(windows)]
pub fn retire_vm_disk(vm_disk: &Path, root: Option<&Path>) -> Vec<String> {
    use dsa_host_core::data_migration::{carried_marker, vm_disk_sidecars};
    let mut files = vec![vm_disk.to_path_buf(), carried_marker(vm_disk)];
    files.extend(vm_disk_sidecars(vm_disk));
    let _guard = match root {
        Some(root) => {
            let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
            match crate::safe_fs::guard_files(root, &files) {
                Ok(guard) => guard,
                Err(why) => {
                    return vec![format!(
                        "{} stays, as its folder is not the one the service expected: {why}",
                        vm_disk.display()
                    )]
                }
            }
        }
        None => Vec::new(),
    };
    match dsa_host_core::data_migration::retire_vm_disk(
        vm_disk,
        |marker| crate::safe_fs::read_plain_file(marker, 4096),
        crate::safe_fs::remove_plain_file,
    ) {
        Ok(removed) if removed.is_empty() => Vec::new(),
        Ok(removed) => vec![format!(
            "Android finished booting on the data carried from the VM's disk, so it goes: \
             removed {}",
            removed
                .iter()
                .map(|file| file.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )],
        Err(why) => vec![format!(
            "{} stays until Android next finishes booting: {why}",
            vm_disk.display()
        )],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const SID: &str = "S-1-5-21-1-2-3-1001";

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dsa-vm-leftovers-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fr15_an_upgrade_removes_what_only_the_vm_used_from_the_machines_folder() {
        let dir = scratch("machine");
        let machine = MachineRoot::at(dir.clone());
        fs::create_dir_all(machine.user_dir(SID)).unwrap();
        fs::create_dir_all(machine.direct_mapped().join("17.0.1")).unwrap();
        fs::write(
            machine.direct_mapped().join("17.0.1").join("system.vhd"),
            b"x",
        )
        .unwrap();
        for file in [
            machine.graphics_device_crash(),
            machine.user_pstore_disk(SID),
            machine.user_zram_disk(SID),
        ] {
            fs::write(file, b"x").unwrap();
        }
        // What the kernel's Android uses stays.
        fs::write(machine.user_addon_disk(SID), b"add-ons").unwrap();
        fs::write(machine.user_dir(SID).join("verified-boot.json"), b"{}").unwrap();
        fs::create_dir_all(machine.kernel_disks()).unwrap();

        let notes = remove_machine_leftovers(&machine);
        assert_eq!(notes.len(), 4, "{notes:?}");
        assert!(!machine.direct_mapped().exists());
        assert!(!machine.graphics_device_crash().exists());
        assert!(!machine.user_pstore_disk(SID).exists());
        assert!(!machine.user_zram_disk(SID).exists());
        assert!(machine.user_addon_disk(SID).exists());
        assert!(machine.user_dir(SID).join("verified-boot.json").exists());
        assert!(machine.kernel_disks().exists());
        // The next start finds nothing to do.
        assert!(remove_machine_leftovers(&machine).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn fr15_the_vm_disk_goes_when_android_has_booted_on_its_carried_data() {
        use dsa_host_core::data_migration::{carried_marker, version_file};
        let dir = scratch("retire");
        let vm = dir.join("android.vhdx");
        fs::write(&vm, b"a VM's disk").unwrap();
        fs::write(version_file(&vm), b"16.0.3").unwrap();
        // Without a record of the carrying, the VM's disk stays.
        assert!(retire_vm_disk(&vm, Some(&dir)).is_empty());
        assert!(vm.exists());
        fs::write(carried_marker(&vm), b"carried\n").unwrap();
        let notes = retire_vm_disk(&vm, Some(&dir));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(!vm.exists());
        assert!(!version_file(&vm).exists());
        assert!(!carried_marker(&vm).exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
