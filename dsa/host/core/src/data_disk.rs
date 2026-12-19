//! The key of the disk Android's data is on, where the guest's kernel is a program of the host.
//!
//! The kernel encrypts every block of that disk on the host's disk, so nothing it keeps of
//! Android's data (file names, sizes, folders, owners, labels) is plain there. Its key comes
//! from the KeyMint root key, which the computer's hardware seals ([`crate::keymint_root`]): it
//! goes where that key goes (a key backup carries it to another computer), and a data reset,
//! which lets that key go, lets it go too. Each start, the host hands it to the kernel's process
//! on its input, never in a file or on a command line.

use dsa_protocol::auth::hmac_sha256;

use crate::host_keys::Secret;

/// The name of the kernel's writable disk Android's data is on (`hosted_disk_writable=data=`).
pub const DATA_DISK: &str = "data";

/// Whether the kernel's command line `cmdline` names the writable disk Android's data is on.
pub fn names_data_disk(cmdline: &str) -> bool {
    let named = format!("hosted_disk_writable={DATA_DISK}=");
    cmdline
        .split_whitespace()
        .any(|word| word.starts_with(&named))
}

/// The data disk's key, made from the KeyMint root key `root` for this purpose alone: knowing
/// it tells nothing of the root key.
pub fn data_disk_key(root: &Secret) -> Secret {
    Secret::from_bytes(hmac_sha256(root.bytes(), b"DSA data disk key"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr51_the_data_disk_is_found_on_the_command_line() {
        assert!(names_data_disk(
            "hosted_disk=system=image/system.img hosted_disk_writable=data=image/data.img"
        ));
        assert!(!names_data_disk("hosted_disk=data=image/data.img"));
        assert!(!names_data_disk(
            "hosted_disk_writable=database=image/x.img"
        ));
        assert!(!names_data_disk(""));
    }

    #[test]
    fn fr51_the_data_disks_key_is_the_root_keys_own_and_not_the_root_key() {
        let root = Secret::from_bytes([7; 32]);
        let key = data_disk_key(&root);
        assert_eq!(key, data_disk_key(&Secret::from_bytes([7; 32])));
        assert_ne!(key, root);
        assert_ne!(key, data_disk_key(&Secret::from_bytes([8; 32])));
    }
}
