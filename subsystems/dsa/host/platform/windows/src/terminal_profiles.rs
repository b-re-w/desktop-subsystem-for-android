//! DSA's profiles in the computer's terminal program: core's Android profiles
//! ([`dsa_host_core::terminal::android_profiles`]) written by the shared core's fragment
//! writer ([`dsa_host_core::terminal::host`]) in DSA's fragment folder.
//!
//! They follow the image store ([`follow`]): written when the service starts, so an
//! installation (which starts it) adds them, and again where the store records that this
//! computer offers other Android versions. An image installed from a folder is recorded by a
//! process of its own (`dsa-hostd install-image`), which follows its store the same way. An
//! uninstallation removes the folder (`dsa-hostd remove-terminal-profiles`).

use dsa_host_core::terminal::{android_profiles, host, PRODUCT};
use dsa_host_core::update::store::ImageStore;

/// Writes one profile for each Android version in `majors`, each opening the shell with the
/// `dsa.exe` beside this program.
pub fn write(majors: &[u32]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dsa = exe.with_file_name("dsa.exe").display().to_string();
    host::write(PRODUCT, &android_profiles(&dsa, "%USERPROFILE%", majors))
}

/// Writes the profiles of the versions `store` offers, now and at each change it records.
pub fn follow(store: &ImageStore) {
    if let Err(why) = store.follow_versions(write_or_log) {
        eprintln!("terminal profiles: the Android versions could not be read ({why})");
    }
}

/// [`write`], with a failure in the log: the profiles are never why Android does not start.
pub fn write_or_log(majors: &[u32]) {
    if let Err(why) = write(majors) {
        eprintln!("terminal profiles: could not write them ({why})");
    }
}

/// Removes DSA's profiles.
pub fn remove() -> Result<(), String> {
    host::remove(PRODUCT)
}
