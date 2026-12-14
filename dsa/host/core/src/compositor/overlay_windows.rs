//! Where an app's overlay windows go on the desktop (the shared core's), with the place of an
//! app's overlays kept as a file of its own in a folder of the user's settings ([`RecordsIn`]).

use std::path::Path;

use crate::settings::RecordsIn;
use crate::APP_MODEL;

pub use dsx_window::compositor::overlay_windows::*;

/// The plane remembered for `package` in `dir`, if one was and it can be read.
pub fn remembered(dir: &Path, package: &str) -> Option<Anchor> {
    dsx_window::compositor::overlay_windows::remembered(&RecordsIn(dir), &APP_MODEL, package)
}

/// Remembers `anchor` as the plane of `package`, in `dir`.
pub fn remember(dir: &Path, package: &str, anchor: Anchor) -> Result<(), String> {
    dsx_window::compositor::overlay_windows::remember(&RecordsIn(dir), &APP_MODEL, package, anchor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr41_the_place_an_app_drag_left_is_remembered_per_app() {
        let dir = std::env::temp_dir().join(format!(
            "dsa-overlay-places-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(remembered(&dir, "skplanet.musicmate"), None);

        let mut plane = OverlayPlane::new(None);
        plane.place((158, 82), (1, 1), || (106, 29));
        let anchor = plane.moved_to((158, 82), (3000, 900));
        remember(&dir, "skplanet.musicmate", anchor).unwrap();

        // The app shows its overlay again, at the same place on the guest's display.
        let mut again = OverlayPlane::new(remembered(&dir, "skplanet.musicmate"));
        assert_eq!(
            again.place((158, 82), (1, 1), || unreachable!()),
            (3000, 900)
        );
        // Another app's overlays are placed afresh.
        assert_eq!(remembered(&dir, "com.example.chat"), None);
        // A name that is no package names no file.
        assert!(remember(&dir, "..\\elsewhere", anchor).is_err());
        assert_eq!(remembered(&dir, "..\\elsewhere"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
