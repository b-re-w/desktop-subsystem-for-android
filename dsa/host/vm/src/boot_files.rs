//! How long the files of one boot (a copy of the kernel, the initrd with the boot's secret)
//! stay on the host's disk.
//!
//! The files hold the boot's secret, so none outlives the time the VM may read it. When that
//! is depends on how the host's hypervisor boots the guest, which its platform says as
//! [`BootFileReads`]:
//!
//! - a direct kernel boot reads the kernel and the initrd while the VM is created and started,
//!   so the files go once the start is over, whether it worked or not;
//! - a firmware boot (Hyper-V on ARM64 starts the kernel's EFI stub from a folder through its
//!   UEFI firmware) reads them only after the VM has started, from inside the guest, so the
//!   files stay until the VM has stopped. Removing them when the start returned left the
//!   firmware an empty folder, and the VM ran without ever loading a kernel.
//!
//! Either way a start that failed removes them, since no VM runs that could read them, and
//! the host clears what a run that ended without stopping its VM left behind when it starts
//! again.
//!
//! [`write_boot_initrd`] writes one boot's initrd with its secret, for a VM and for a kernel that
//! is a program of the host alike.

use std::path::{Path, PathBuf};

/// When the VM reads the files of its boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootFileReads {
    /// While it is created and started: the files may go once the start is over.
    AtStart,
    /// After it has started, from inside the guest: the files stay until it has stopped.
    WhileRunning,
}

/// Holds the files of the running boot for as long as its VM may read them. `T` is the
/// platform's handle on them, which removes them when it is dropped.
#[derive(Debug)]
pub struct BootFilesKeeper<T> {
    reads: BootFileReads,
    held: Option<T>,
}

impl<T> BootFilesKeeper<T> {
    pub fn new(reads: BootFileReads) -> BootFilesKeeper<T> {
        BootFilesKeeper { reads, held: None }
    }

    /// The VM started from `files`: they are kept while it may still read them, and removed
    /// now otherwise. Files of an earlier boot still held are removed first.
    pub fn started(&mut self, files: T) {
        self.held = None;
        match self.reads {
            BootFileReads::AtStart => drop(files),
            BootFileReads::WhileRunning => self.held = Some(files),
        }
    }

    /// The VM has stopped, or never ran: nothing can read the files any more.
    pub fn stopped(&mut self) {
        self.held = None;
    }

    /// Whether files of a boot are kept now.
    pub fn holds_files(&self) -> bool {
        self.held.is_some()
    }
}

/// A file that is removed when this is dropped.
pub struct TransientFile(pub PathBuf);

impl Drop for TransientFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes `initrd`, then `properties` as Android's ramdisk property file when there are any,
/// with `secret` and `more` appended as bootconfig, to `path`, readable only by the account
/// the host runs as until the VM is let in.
pub fn write_boot_initrd(
    initrd: &Path,
    properties: Option<&str>,
    secret: &dsa_protocol::auth::BootSecret,
    more: &str,
    path: &Path,
) -> Result<TransientFile, String> {
    let mut image = dsa_host_core::start_failure::read_image_initrd(initrd)?;
    if let Some(properties) = properties {
        image = dsa_host_core::device_identity::append_overlay(
            &image,
            &dsa_host_core::device_identity::ramdisk_overlay(properties),
        );
    }
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("could not create {}: {e}", folder.display()))?;
    }
    let file = TransientFile(path.to_path_buf());
    let text = format!("{}{more}", dsa_protocol::auth::bootconfig_entry(secret));
    std::fs::write(path, crate::bootconfig::append(&image, &text))
        .map_err(|e| format!("could not write the boot's initrd {}: {e}", path.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// Files that count how many times they were removed.
    struct Files(Rc<Cell<u32>>);

    impl Drop for Files {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn fr27_a_firmware_boot_keeps_its_files_until_the_vm_has_stopped() {
        let removed = Rc::new(Cell::new(0));
        let mut keeper = BootFilesKeeper::new(BootFileReads::WhileRunning);
        keeper.started(Files(Rc::clone(&removed)));
        assert_eq!(removed.get(), 0, "the firmware reads them after the start");
        assert!(keeper.holds_files());
        keeper.stopped();
        assert_eq!(removed.get(), 1);
        assert!(!keeper.holds_files());
    }

    #[test]
    fn fr27_a_direct_kernel_boot_removes_its_files_once_the_start_is_over() {
        let removed = Rc::new(Cell::new(0));
        let mut keeper = BootFilesKeeper::new(BootFileReads::AtStart);
        keeper.started(Files(Rc::clone(&removed)));
        assert_eq!(removed.get(), 1, "the VM read them while it started");
        assert!(!keeper.holds_files());
        keeper.stopped();
        assert_eq!(removed.get(), 1);
    }

    #[test]
    fn fr27_a_new_boot_removes_the_files_an_earlier_one_left() {
        let (first, second) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let mut keeper = BootFilesKeeper::new(BootFileReads::WhileRunning);
        keeper.started(Files(Rc::clone(&first)));
        keeper.started(Files(Rc::clone(&second)));
        assert_eq!((first.get(), second.get()), (1, 0));
        drop(keeper);
        assert_eq!(second.get(), 1, "dropping the keeper removes what it holds");
    }
}
