//! Updating the Android image: a signed list of images, the rules for choosing one, the
//! store that stages it beside the running image, and the trial boot that keeps it or
//! goes back.
//!
//! - [`manifest`]: the release list and its Ed25519 signature. Nothing in an unsigned or
//!   wrongly signed list is ever used.
//! - [`policy`]: which image to move to. Only supported Android versions, never a lower
//!   major version (Android cannot move user data back), and never a build that already
//!   failed to boot here.
//! - [`store`]: images side by side on disk. A new image is downloaded and checked against
//!   its hash before it becomes current, and the previous one is kept until the new one
//!   has booted.
//! - [`trial`]: boots a newly staged image and, when it does not finish booting in time,
//!   goes back to the previous image and starts that instead.
//!
//! - [`current`]: which image the next boot starts from.
//! - [`versions`]: the supported Android versions and the one a computer follows.
//! - [`service`]: the periodic check and a user's Android that boots a new image on trial.
//! - [`local`]: installing an image from a folder on this computer through the same checks,
//!   for testing a build that was never published.
//! - [`restart`]: restarting a user's running Android into an image downloaded after it
//!   started, at once while no app window is open and after asking otherwise, so the update
//!   is applied without the user restarting Android.
//!
//! Updating DSA itself follows the same pattern:
//!
//! - [`program`]: the signed program list, which names the newest release and its setup
//!   file, and the rule that only a newer version is ever installed.
//! - [`program_service`]: downloading that setup file, running it once no user's Android
//!   is running (or at once when a user asks), and telling the users how it went.
//!
//! Both tell the user on the desktop through [`alerts`]: an update that is ready, one that was
//! applied, and one that failed.
//!
//! Downloading is behind [`store::Fetch`], and [`web`] is what does it on every host.
//!
//! What every subsystem's updates share is in the shared core ([`dsx_api::update`]): the
//! signature check of a list, [`UpdateError`], the program list's format, versions and channels,
//! reading the lists and choosing one, the download of a file a list names, and what setup's
//! exit code says.

pub mod alerts;
pub mod current;
pub mod local;
pub mod manifest;
pub mod policy;
pub mod program;
pub mod program_service;
pub mod restart;
pub mod service;
pub mod store;
pub mod trial;
pub mod versions;

pub use dsx_api::update::UpdateError;
pub(crate) use dsx_api::update::{check_signature, from_hex, to_hex};

/// What reads addresses in the name of DSA `version`: an update's files from the web or from a
/// mirror on a drive, and the documents a passkey check goes by.
pub fn web(version: &str) -> dsx_api::web::Web {
    dsx_api::web::Web::new(format!("DSA/{version}"))
}
