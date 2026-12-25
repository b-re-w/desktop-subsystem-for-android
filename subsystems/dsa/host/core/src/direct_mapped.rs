//! What an image says of the uncompressed copy of its system disk, which a start mounts from.
//!
//! The kernel reads the copy as a file of the host and maps its files from the host's file cache
//! (DAX), so the host's cache is the only copy of Android's system files. `image.json` describes
//! the copy under `"direct_mapped"`:
//! - the copy itself (`system_disk`): not the image's own disk, whose read-only partitions are
//!   compressed and so cannot be mapped, but the uncompressed one the host makes of it
//!   ([`crate::direct_mapped_disk`]) and checks against the hash given here. Its super partition
//!   is smaller than the image's, so the kernel command line's partition list gives the copy's
//!   size for it ([`crate::hosted_boot::kernel_cmdline`]);
//! - the mount table for it (`fstab.<suffix>`): the logical partitions mount with `dax=always`
//!   and without dm-verity, which cannot pass DAX through, all but those named as verified
//!   (`verified_partitions`). The copy keeps those as the image has them, and they keep
//!   dm-verity, so the guest's first stage still checks the verified boot data (vbmeta and the
//!   boot images). The mapped partitions are checked on the host instead: the copy matches the
//!   image's hash and is attached read only.
//!
//! An image without a usable description, or whose copy this host does not make, has none
//! ([`ImageSupport::from_image_dir`]), and no start is made of it.

use std::path::Path;

use serde_json::Value;

use crate::direct_mapped_disk::SystemDisk;

/// The kernel command line's boot devices: the platform devices Android's first stage looks for
/// its disks below.
pub const BOOT_DEVICES_KEY: &str = "androidboot.boot_devices";
/// The kernel command line's mount table suffix (`fstab.<suffix>`).
pub const FSTAB_SUFFIX_KEY: &str = "androidboot.fstab_suffix";
/// The kernel command line's partition list (`blkdevparts=<disk>:<size>@<offset>(<name>),...`).
pub const PARTITIONS_KEY: &str = "blkdevparts";
/// The system disk's super partition, by the name the partition list gives it.
pub const SUPER_PARTITION: &str = "super";

/// What an image says about the copy of its system disk in `image.json` (`"direct_mapped"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSupport {
    /// The mount table for the copy, `fstab.<fstab_suffix>`.
    pub fstab_suffix: String,
    /// The copy of the system disk, as the image build made it.
    pub system_disk: SystemDisk,
    /// The logical partitions the copy keeps as they are, which the mount table still
    /// verifies with dm-verity (names without their slot suffix).
    pub verified_partitions: Vec<String>,
    /// The mount table a start names, `fstab.<hosted_fstab_suffix>`: the same partitions as
    /// `fstab_suffix`'s, with no swap, since the guest's memory is the host's. `None` for an image
    /// from before the table.
    pub hosted_fstab_suffix: Option<String>,
}

/// Whether `suffix` can name a mount table on the kernel command line, or a partition.
fn is_plain_suffix(suffix: &str) -> bool {
    !suffix.is_empty()
        && suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl ImageSupport {
    /// What the image's `image.json`, `manifest`, says of the copy; `None` for an image that says
    /// nothing of one, or with a copy of its system disk this host does not make.
    pub fn from_manifest(manifest: &Value) -> Option<ImageSupport> {
        let entry = manifest.get("direct_mapped")?;
        let fstab_suffix = entry.get("fstab_suffix")?.as_str()?;
        if !is_plain_suffix(fstab_suffix) {
            return None;
        }
        let system_disk: SystemDisk =
            serde_json::from_value(entry.get("system_disk")?.clone()).ok()?;
        if !system_disk.is_usable() {
            return None;
        }
        let verified_partitions = match entry.get("verified_partitions") {
            None => Vec::new(),
            Some(list) => list
                .as_array()?
                .iter()
                .map(|name| {
                    name.as_str()
                        .filter(|n| is_plain_suffix(n))
                        .map(str::to_string)
                })
                .collect::<Option<Vec<_>>>()?,
        };
        let hosted_fstab_suffix = match entry.get("hosted_fstab_suffix") {
            None => None,
            Some(name) => Some(name.as_str().filter(|n| is_plain_suffix(n))?.to_string()),
        };
        Some(ImageSupport {
            fstab_suffix: fstab_suffix.to_string(),
            system_disk,
            verified_partitions,
            hosted_fstab_suffix,
        })
    }

    /// The mount table a start names: the image's own table for it, or, for an image from before
    /// that table, the copy's other one.
    pub fn hosted_fstab(&self) -> &str {
        self.hosted_fstab_suffix
            .as_deref()
            .unwrap_or(&self.fstab_suffix)
    }

    /// The support of the image in the folder `dir`, from its `image.json`.
    pub fn from_image_dir(dir: &Path) -> Option<ImageSupport> {
        let text = std::fs::read_to_string(dir.join("image.json")).ok()?;
        let manifest: Value = serde_json::from_str(&text).ok()?;
        ImageSupport::from_manifest(&manifest)
    }
}

/// A partition list (`<disk>:<size>@<offset>(<name>[:<uuid>]),...`, disks separated by `;`)
/// with `bytes` as the super partition's size.
pub(crate) fn with_super_size(list: &str, bytes: u64) -> String {
    list.split(';')
        .map(|disk| {
            let Some((name, parts)) = disk.split_once(':') else {
                return disk.to_string();
            };
            let parts: Vec<String> = parts
                .split(',')
                .map(|part| {
                    let label = part
                        .split_once('(')
                        .map(|(_, rest)| rest.trim_end_matches(')'))
                        .unwrap_or("");
                    let partition = label.split(':').next().unwrap_or("");
                    match part.split_once('@') {
                        Some((_, rest)) if partition == SUPER_PARTITION => {
                            format!("{bytes}@{rest}")
                        }
                        _ => part.to_string(),
                    }
                })
                .collect();
            format!("{name}:{}", parts.join(","))
        })
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk() -> SystemDisk {
        SystemDisk {
            format: crate::direct_mapped_disk::FORMAT,
            bytes: 2304 << 20,
            sha256: "ab".repeat(32),
            super_bytes: 2048 << 20,
        }
    }

    fn support() -> ImageSupport {
        ImageSupport {
            fstab_suffix: "dsa_dax".into(),
            system_disk: disk(),
            verified_partitions: vec!["odm".into()],
            hosted_fstab_suffix: None,
        }
    }

    #[test]
    fn nfr1_an_image_says_which_mount_table_and_disk_its_direct_mapped_mode_boots_with() {
        let manifest = serde_json::json!({
            "version": "17.0.0-1-1",
            "direct_mapped": {
                "fstab_suffix": "dsa_dax",
                "verified_partitions": ["odm"],
                "system_disk": serde_json::to_value(disk()).unwrap(),
            },
        });
        assert_eq!(ImageSupport::from_manifest(&manifest), Some(support()));
        // An image from before the mode, one whose table cannot be named, and one without a
        // copy of its system disk this host makes all have none to boot from.
        assert_eq!(
            ImageSupport::from_manifest(&serde_json::json!({"version": "1"})),
            None
        );
        let odd = serde_json::json!({"direct_mapped": {"fstab_suffix": "dsa dax=1",
            "system_disk": serde_json::to_value(disk()).unwrap()}});
        assert_eq!(ImageSupport::from_manifest(&odd), None);
        let compressed = serde_json::json!({"direct_mapped": {"fstab_suffix": "dsa_dax",
            "uncompressed_erofs": false}});
        assert_eq!(ImageSupport::from_manifest(&compressed), None);
        let mut newer = disk();
        newer.format += 1;
        let newer = serde_json::json!({"direct_mapped": {"fstab_suffix": "dsa_dax",
            "system_disk": serde_json::to_value(newer).unwrap()}});
        assert_eq!(ImageSupport::from_manifest(&newer), None);
    }

    #[test]
    fn fr51_an_image_names_the_table_a_boot_on_the_kernel_process_mounts_with() {
        let manifest = serde_json::json!({
            "direct_mapped": {
                "fstab_suffix": "dsa_dax",
                "verified_partitions": ["odm"],
                "hosted_fstab_suffix": "dsa_hosted",
                "system_disk": serde_json::to_value(disk()).unwrap(),
            },
        });
        let parsed = ImageSupport::from_manifest(&manifest).unwrap();
        assert_eq!(parsed.hosted_fstab_suffix.as_deref(), Some("dsa_hosted"));
        assert_eq!(parsed.hosted_fstab(), "dsa_hosted");
        // An image from before the table boots with the copy's other one.
        assert_eq!(support().hosted_fstab(), "dsa_dax");
        // A name the command line cannot carry is not an image this host boots.
        let odd = serde_json::json!({"direct_mapped": {"fstab_suffix": "dsa_dax",
            "hosted_fstab_suffix": "dsa hosted", "system_disk": serde_json::to_value(disk()).unwrap()}});
        assert_eq!(ImageSupport::from_manifest(&odd), None);
    }
}
