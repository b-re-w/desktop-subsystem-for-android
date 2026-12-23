//! DSA's profiles in the computer's terminal program: core's Android profiles
//! ([`dsa_host_core::terminal::android_profiles`]) written by the shared core's fragment
//! writer ([`dsa_host_core::terminal::host`]) in DSA's fragment folder.
//!
//! The service writes them each time it starts, so an installation (which starts it) adds the
//! profiles and a new set of Android versions shows at the next start; an uninstallation
//! removes the folder (`dsa-hostd remove-terminal-profiles`).

use dsa_host_core::terminal::{android_profiles, host, PRODUCT};

/// Writes one profile for each Android version in `majors`, each opening the shell with the
/// `dsa.exe` beside this program.
pub fn write(majors: &[u32]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dsa = exe.with_file_name("dsa.exe").display().to_string();
    host::write(PRODUCT, &android_profiles(&dsa, "%USERPROFILE%", majors))
}

/// Removes DSA's profiles.
pub fn remove() -> Result<(), String> {
    host::remove(PRODUCT)
}
