//! The initrd of one boot: the image's initrd, Android's ramdisk properties when there are any,
//! and the boot's secret with more lines appended as the kernel's bootconfig ([`crate::bootconfig`]).
//! It is written for the boot alone and removed when the boot no longer needs it.

use std::path::{Path, PathBuf};

use dsa_protocol::auth::{bootconfig_entry, BootSecret};

use crate::bootconfig;
use crate::device_identity::{append_overlay, ramdisk_overlay};

/// A file that is removed when this is dropped.
pub struct TransientFile(pub PathBuf);

impl Drop for TransientFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes `initrd`, then `properties` as Android's ramdisk property file when there are any,
/// with `secret` and `more` appended as bootconfig, to `path`, readable only by the account
/// the host runs as until the guest is let in.
pub fn write_boot_initrd(
    initrd: &Path,
    properties: Option<&str>,
    secret: &BootSecret,
    more: &str,
    path: &Path,
) -> Result<TransientFile, String> {
    let mut image = crate::start_failure::read_image_initrd(initrd)?;
    if let Some(properties) = properties {
        image = append_overlay(&image, &ramdisk_overlay(properties));
    }
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("could not create {}: {e}", folder.display()))?;
    }
    let file = TransientFile(path.to_path_buf());
    let text = format!("{}{more}", bootconfig_entry(secret));
    std::fs::write(path, bootconfig::append(&image, &text))
        .map_err(|e| format!("could not write the boot's initrd {}: {e}", path.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("dsa-boot-initrd-{name}-{}", std::process::id());
            let folder = Self(std::env::temp_dir().join(name));
            let _ = std::fs::remove_dir_all(&folder.0);
            std::fs::create_dir_all(&folder.0).unwrap();
            folder
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pr6_the_file_with_the_boots_secret_is_gone_once_nobody_holds_it() {
        let folder = Folder::new("gone");
        let image = folder.0.join("initrd");
        std::fs::write(&image, "the image's files").unwrap();
        let secret = BootSecret::generate().unwrap();
        let path = folder.0.join("boot/first-files");
        let file = write_boot_initrd(&image, None, &secret, "more = \"1\"\n", &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("the image's files"));
        assert!(text.contains(bootconfig_entry(&secret).trim()));
        drop(file);
        assert!(!path.exists());
        // The image's own file never had it.
        assert_eq!(std::fs::read(&image).unwrap(), b"the image's files");
    }

    #[test]
    fn pr6_a_boot_without_the_images_first_files_writes_the_secret_nowhere() {
        let folder = Folder::new("none");
        let path = folder.0.join("boot/first-files");
        let secret = BootSecret::generate().unwrap();
        let made = write_boot_initrd(&folder.0.join("initrd"), None, &secret, "", &path);
        assert!(made.is_err());
        assert!(!path.exists());
    }
}
