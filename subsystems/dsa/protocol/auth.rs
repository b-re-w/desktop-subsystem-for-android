//! How one boot's secret gets to Android: as a bootconfig entry, which apps cannot read. The secret
//! itself, and what proves that a peer knows it, are the core's ([`dsx_protocol::auth`]).

pub use dsx_protocol::auth::*;

/// The bootconfig key the host puts the secret under. It must not start with
/// `androidboot.`: Android copies those into system properties, which every app can read.
pub const BOOTCONFIG_KEY: &str = "dsa.control.secret";

/// The bootconfig line that carries `secret`, newline included.
pub fn bootconfig_entry(secret: &BootSecret) -> String {
    format!("{BOOTCONFIG_KEY} = \"{}\"\n", secret.to_hex())
}

/// Finds the secret in the text of the guest's `/proc/bootconfig`, which lists one
/// `key = "value"` per line.
pub fn secret_from_bootconfig(text: &str) -> Option<BootSecret> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if key.trim() != BOOTCONFIG_KEY {
            return None;
        }
        BootSecret::from_hex(value.trim().trim_matches('"'))
    })
}
