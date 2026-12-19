//! Which monitor an app's window opens on, and where (the shared core's), with what is
//! remembered of an app's last window kept as a file of its own in a folder of the user's
//! settings ([`RecordsIn`]).

use std::path::Path;

use crate::settings::RecordsIn;
use crate::APP_MODEL;

pub use dsx_window::compositor::window_monitor::*;

use dsx_window::compositor::window_monitor as core;

/// The ID of the monitor `package`'s last window closed on, as remembered in `dir`, if one was
/// and it can be read.
pub fn remembered_monitor(dir: &Path, package: &str) -> Option<String> {
    core::remembered_monitor(&RecordsIn(dir), &APP_MODEL, package)
}

/// The size `package`'s last window closed at, as remembered in `dir`, if it was and it can be
/// read.
pub fn remembered_closed_size(dir: &Path, package: &str) -> Option<ClosedSize> {
    core::remembered_closed_size(&RecordsIn(dir), &APP_MODEL, package)
}

/// Remembers, in `dir`, that `package`'s last window closed at `closed`. The monitor it closed
/// on stays as it was remembered.
pub fn remember_closed_size(dir: &Path, package: &str, closed: ClosedSize) -> Result<(), String> {
    core::remember_closed_size(&RecordsIn(dir), &APP_MODEL, package, closed)
}

/// Remembers, in `dir`, that `package`'s last window closed on the monitor `id`.
pub fn remember_monitor(dir: &Path, package: &str, id: &str) -> Result<(), String> {
    core::remember_monitor(&RecordsIn(dir), &APP_MODEL, package, id)
}

/// What a window program remembers of its app's windows, as files in `dir` (a folder of the
/// user's DSA folder), for every host's window code.
pub struct PlacesIn(pub std::path::PathBuf);

impl dsx_window::records::AppPlaces for PlacesIn {
    fn closed_size(&self, package: &str) -> Option<ClosedSize> {
        remembered_closed_size(&self.0, package)
    }

    fn remember_closed_size(&self, package: &str, closed: ClosedSize) -> Result<(), String> {
        remember_closed_size(&self.0, package, closed)
    }

    fn monitor(&self, package: &str) -> Option<String> {
        remembered_monitor(&self.0, package)
    }

    fn remember_monitor(&self, package: &str, id: &str) -> Result<(), String> {
        remember_monitor(&self.0, package, id)
    }

    fn overlay_plane(&self, package: &str) -> Option<super::overlay_windows::Anchor> {
        super::overlay_windows::remembered(&self.0, package)
    }

    fn remember_overlay_plane(
        &self,
        package: &str,
        anchor: super::overlay_windows::Anchor,
    ) -> Result<(), String> {
        super::overlay_windows::remember(&self.0, package, anchor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr4_the_monitor_an_apps_last_window_closed_on_is_remembered_for_it() {
        let dir = std::env::temp_dir().join(format!(
            "dsa-window-monitor-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let flo = "skplanet.musicmate";
        assert_eq!(remembered_monitor(&dir, flo), None);
        let id = r"\\?\DISPLAY#GSM5B09#5&2bd7ba7f&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        remember_monitor(&dir, flo, id).unwrap();
        assert_eq!(remembered_monitor(&dir, flo).as_deref(), Some(id));
        // Each app has its own.
        assert_eq!(remembered_monitor(&dir, "com.example.notes"), None);
        remember_monitor(&dir, flo, r"\\.\DISPLAY2").unwrap();
        assert_eq!(
            remembered_monitor(&dir, flo).as_deref(),
            Some(r"\\.\DISPLAY2")
        );
        // Nothing is kept for a name that is no package, or an ID that is no ID.
        assert!(remember_monitor(&dir, "../evil", id).is_err());
        assert!(remember_monitor(&dir, flo, "").is_err());
        assert!(remember_monitor(&dir, flo, "two\nlines").is_err());
        assert!(remember_monitor(&dir, flo, &"x".repeat(MAX_MONITOR_ID + 1)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr4_the_size_an_apps_last_window_closed_at_is_remembered_with_its_monitor() {
        let dir = std::env::temp_dir().join(format!(
            "dsa-window-closed-size-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let flo = "skplanet.musicmate";
        assert_eq!(remembered_closed_size(&dir, flo), None);
        // A file from before the size was kept has only the monitor.
        std::fs::write(
            dir.join(format!("{flo}.monitor.json")),
            r#"{ "monitor": "right" }"#,
        )
        .unwrap();
        assert_eq!(remembered_monitor(&dir, flo).as_deref(), Some("right"));
        assert_eq!(remembered_closed_size(&dir, flo), None);
        // FLO closed at 577x815 at 164 dpi, the density of a 125% monitor.
        let closed = ClosedSize {
            size: (577, 815),
            density: 164,
        };
        remember_closed_size(&dir, flo, closed).unwrap();
        assert_eq!(remembered_closed_size(&dir, flo), Some(closed));
        assert_eq!(remembered_monitor(&dir, flo).as_deref(), Some("right"));
        // The monitor it closed on is written after the size; the size stays.
        remember_monitor(&dir, flo, "left").unwrap();
        assert_eq!(remembered_monitor(&dir, flo).as_deref(), Some("left"));
        assert_eq!(remembered_closed_size(&dir, flo), Some(closed));
        // Each app has its own.
        assert_eq!(remembered_closed_size(&dir, "com.example.notes"), None);
        // Nothing is kept for a size that is no size.
        for bad in [
            ClosedSize {
                size: (0, 815),
                density: 164,
            },
            ClosedSize {
                size: (577, 815),
                density: 0,
            },
            ClosedSize {
                size: (577, MAX_CLOSED_LENGTH + 1),
                density: 164,
            },
        ] {
            assert!(remember_closed_size(&dir, flo, bad).is_err());
        }
        assert!(remember_closed_size(&dir, "../evil", closed).is_err());
        assert_eq!(remembered_closed_size(&dir, flo), Some(closed));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
