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

/// The profiles' picture, which the installer puts beside the programs. Windows Terminal says that
/// it takes a picture file, and says nothing of the icon inside a program.
pub const ICON: &str = "dsa.ico";

/// Writes one profile for each Android version in `majors`, each opening the shell with the
/// `dsa.exe` beside this program, and showing the [`ICON`] beside it.
pub fn write(majors: &[u32]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let beside = |name: &str| exe.with_file_name(name).display().to_string();
    let profiles = android_profiles(&beside("dsa.exe"), &beside(ICON), "%USERPROFILE%", majors);
    host::write(PRODUCT, &profiles)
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

#[cfg(test)]
mod tests {
    use super::ICON;

    #[test]
    fn fr46_the_installer_puts_the_profiles_picture_beside_the_programs() {
        let package = include_str!("../installer/dsa.wxs").replace("\r\n", "\n");
        let file = format!(r#"<File Id="DsaIcon" Source="$(SourceDir)\{ICON}" KeyPath="yes" />"#);
        let folder = package
            .split("<ComponentGroup ")
            .find(|group| group.contains(&file))
            .expect("the package has no such file");
        assert!(folder.starts_with(r#"Id="Service" Directory="INSTALLFOLDER">"#));
        let build = include_str!("../installer/build.ps1");
        assert!(build.contains(&format!(r#"(Join-Path $stage "{ICON}")"#)));
        // The picture itself: an icon file's header, for several sizes.
        let icon = include_bytes!("../installer/setup-ui/assets/logo.ico");
        assert_eq!(icon[..4], [0, 0, 1, 0]);
        assert!(icon[4] > 1);
    }
}
