//! DSA's part of the program list ([`dsx_api::update::program`], re-exported here): checking a
//! list that names a new DSA, deciding whether to install it, and why DSA was not updated, in
//! the words that name DSA.

use std::cmp::Ordering;
use std::fmt;

use ed25519_dalek::VerifyingKey;

use super::{check_signature, from_hex};

pub use dsx_api::update::program::*;

/// Why the program was not updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramError {
    /// Program updates are turned off, or no program list is configured.
    Off(String),
    /// The program list's signature is missing or does not match a trusted key.
    BadSignature(String),
    /// The program list is not one this build can read.
    BadList(String),
    /// The offered version breaks a rule; the text says which and why.
    Refused(String),
    /// The setup file could not be downloaded, or did not match its hash or size.
    Download(String),
    /// Reading or writing the update folder failed.
    Store(String),
    /// Setup could not be started.
    Install(String),
}

impl fmt::Display for ProgramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProgramError::Off(why) => write!(f, "DSA does not update itself here: {why}"),
            ProgramError::BadSignature(why) => {
                write!(f, "the program list is not signed by the project: {why}")
            }
            ProgramError::BadList(why) => write!(f, "the program list is not usable: {why}"),
            ProgramError::Refused(why) => write!(f, "DSA was not updated: {why}"),
            ProgramError::Download(why) => {
                write!(f, "downloading the new version of DSA failed: {why}")
            }
            ProgramError::Store(why) => write!(f, "the program update folder: {why}"),
            ProgramError::Install(why) => write!(f, "starting setup failed: {why}"),
        }
    }
}

impl std::error::Error for ProgramError {}

/// Checks `signature_hex` over `bytes` against `keys`, then parses and checks the list.
/// Nothing is parsed before the signature has been verified.
pub fn verify(
    bytes: &[u8],
    signature_hex: &str,
    keys: &[VerifyingKey],
) -> Result<ProgramManifest, ProgramError> {
    check_signature(bytes, signature_hex, keys).map_err(ProgramError::BadSignature)?;
    let list: ProgramManifest =
        serde_json::from_slice(bytes).map_err(|e| ProgramError::BadList(e.to_string()))?;
    if list.format != FORMAT {
        return Err(ProgramError::BadList(format!(
            "format {} (this build reads format {FORMAT}); install the new version of DSA by hand",
            list.format
        )));
    }
    Version::parse(&list.version).map_err(ProgramError::BadList)?;
    if from_hex::<32>(&list.setup.sha256).is_none() {
        return Err(ProgramError::BadList(format!(
            "the hash of the setup file of {} is not SHA-256 in hexadecimal",
            list.version
        )));
    }
    Ok(list)
}

/// What to do with the version a list offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramDecision {
    /// Install it: it is newer than the running version.
    Install(Version),
    /// Nothing to do; the text says what was offered and why it is not installed.
    NotNewer(String),
}

/// Decides whether to move from `running` to what `list` offers. Only a newer version is
/// ever installed; an equal or lower one is not, and the reason says so.
pub fn decide(running: &str, list: &ProgramManifest) -> Result<ProgramDecision, ProgramError> {
    let running = Version::parse(running).map_err(|why| {
        ProgramError::Refused(format!(
            "the running version cannot be compared with the list's: {why}"
        ))
    })?;
    let offered = Version::parse(&list.version).map_err(ProgramError::BadList)?;
    Ok(match offered.cmp(&running) {
        Ordering::Greater => ProgramDecision::Install(offered),
        Ordering::Equal => ProgramDecision::NotNewer(format!(
            "the program list offers DSA {offered}, which is the version installed"
        )),
        Ordering::Less => ProgramDecision::NotNewer(format!(
            "the program list offers DSA {offered}, which is older than the installed \
             {running}; DSA is never moved to a lower version"
        )),
    })
}
