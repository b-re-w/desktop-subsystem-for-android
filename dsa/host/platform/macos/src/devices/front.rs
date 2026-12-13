//! Whether a game controller's buttons and sticks reach Android: while one of Android's
//! windows is in front, and after, while the last Android app in front keeps its focus (the
//! Games page's "keep game focus").
//!
//! Each Android app's windows belong to that app's own window host, a small app of its own
//! whose bundle identifier starts with [`BUNDLE_PREFIX`] (the window host's helper bundle in
//! DSA.app, [`HELPER_BUNDLE`], hosts a window before an app has its own). The Mac tells
//! every program when another app comes to the front (`NSWorkspace`'s
//! `didActivateApplicationNotification`); nothing asks on a timer.

use dsa_host_core::gamepads::controllers_reach_guest;

use crate::shell::app_stubs::{bundle_identifier, BUNDLE_PREFIX};

/// DSA.app's own bundle identifier. Its program is the settings app, which shows no Android
/// window.
pub const DSA_BUNDLE: &str = "org.thisisthepy.dsa";

/// The bundle identifier of the window host's helper bundle in DSA.app.
pub const HELPER_BUNDLE: &str = "org.thisisthepy.dsa.window-host";

/// Whether the app with bundle identifier `bundle` shows Android's windows.
pub fn is_android_window_host(bundle: &str) -> bool {
    bundle == HELPER_BUNDLE || bundle.starts_with(BUNDLE_PREFIX)
}

/// Whether the controllers reach Android once the app `front` (a bundle identifier) is in
/// front, when `last` was the last Android app in front and `keeps_focus` lists the packages
/// that keep their focus.
pub fn reach(front: &str, last: Option<&str>, keeps_focus: &[String]) -> bool {
    let in_front = is_android_window_host(front);
    let kept = last.is_some_and(|bundle| {
        keeps_focus
            .iter()
            .any(|package| bundle_identifier(package) == bundle)
    });
    controllers_reach_guest(in_front, kept)
}

#[cfg(target_os = "macos")]
pub use watch::{follow, KeepsFocus};

#[cfg(target_os = "macos")]
mod watch {
    use std::sync::Arc;

    use dsa_host_core::gamepads::PadSignals;
    use dsx_hal::gamepads::host::{follow_front, FrontApps};

    use super::{is_android_window_host, reach};

    /// The packages that keep their focus, asked of the service when an Android app leaves
    /// the front.
    pub type KeepsFocus = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

    /// Follows the app in front and tells `signals` whether the controllers reach Android
    /// each time that changes.
    pub fn follow(signals: PadSignals, keeps_focus: KeepsFocus) {
        let apps = FrontApps {
            shows_guest: is_android_window_host,
            reach_after: Arc::new(move |front: &str, last: &str| {
                reach(front, Some(last), &keeps_focus())
            }),
        };
        follow_front(
            apps,
            Arc::new(move |active| signals.active(active)),
            crate::objc::ON_MAIN,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr30_a_controller_reaches_android_only_while_its_window_is_in_front() {
        assert!(is_android_window_host(HELPER_BUNDLE));
        assert!(!is_android_window_host(DSA_BUNDLE));
        assert!(is_android_window_host(
            &crate::shell::app_stubs::bundle_identifier("com.example.game")
        ));
        assert!(!is_android_window_host("com.apple.Safari"));
        assert!(!is_android_window_host("org.thisisthepy.dsa.devices"));
        assert!(!is_android_window_host(""));
    }

    #[test]
    fn fr44_controllers_reach_a_game_that_keeps_focus_after_another_mac_app_comes_in_front() {
        let game = bundle_identifier("com.example.game");
        let keeps = vec!["com.example.game".to_string()];
        assert!(reach(&game, None, &[]));
        assert!(reach("com.apple.Safari", Some(&game), &keeps));
        assert!(!reach("com.apple.Safari", Some(&game), &[]));
        assert!(!reach("com.apple.Safari", None, &keeps));
    }
}
