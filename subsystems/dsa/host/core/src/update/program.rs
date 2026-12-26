//! Updating DSA itself through the shared core's program list ([`dsx_api::update::program`],
//! re-exported here): [`verify`] and [`decide`] with DSA's name in what they say.

use ed25519_dalek::VerifyingKey;

pub use dsx_api::update::program::*;

/// DSA's name in the messages about its updates.
pub const PRODUCT: &str = "DSA";

/// [`dsx_api::update::program::verify`] for a list of DSA's.
pub fn verify(
    bytes: &[u8],
    signature_hex: &str,
    keys: &[VerifyingKey],
) -> Result<ProgramManifest, ProgramError> {
    dsx_api::update::program::verify(PRODUCT, bytes, signature_hex, keys)
}

/// [`dsx_api::update::program::decide`] for the DSA of version `running`.
pub fn decide(running: &str, list: &ProgramManifest) -> Result<ProgramDecision, ProgramError> {
    dsx_api::update::program::decide(PRODUCT, running, list)
}
