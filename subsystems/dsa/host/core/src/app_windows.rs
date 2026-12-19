//! A user's window settings for each app (the shared core's), and Android's apps that take
//! another default than the rest: the lists [`crate::APP_MODEL`] hands the core.
//!
//! The settings app's Apps page and `dsa app-window` change the settings through the local
//! API; the service keeps them beside the user's other settings, and the user's window manager
//! reads them when an app's window opens. An app with the defaults (resizable, opening at the
//! size Android gives its task, scaling its own way, under the unified title bar) has no entry.

use crate::GUEST_MODEL;

pub use dsx_window::app_windows::*;

/// The apps whose windows DSA scales the system way unless the user chose otherwise: apps that
/// break when their density changes while they run, so that only restarting their process
/// would repair them. [`DpiScaling::Auto`] is [`DpiScaling::System`] for these, and for every
/// other app it follows what the app says of a change of density. This is the only copy of the
/// list: the window
/// manager, `dsa app-window` and, through it, the settings apps all read it from here.
pub const SYSTEM_SCALED_BY_DEFAULT: &[&str] = &[
    // YouTube keeps values that depend on the density in its process. Moved to a monitor of
    // another scale, its bottom tabs are squashed and covered by the content, and its
    // miniplayer turns green, whether it handles the new density itself or its activity is
    // recreated; only a restart of its process draws it right again. Scaled the system way it
    // stays whole, and its text is sharp enough on a 125% monitor (measured on 2026-11-14).
    "com.google.android.youtube",
];

/// The apps whose tasks draw in the title bar unless the user chose otherwise: apps with a top
/// bar that belongs in a desktop window's title bar row, such as a browser's tab strip. This is
/// the only copy of the list: the window manager, `dsa app-window` and, through it, the settings
/// apps all read it from here. How a listed app gets there depends on the app:
/// [`DESKTOP_CAPTION_APPS`] say which put their top bar there themselves once their windows get
/// the caption bar insets of Android's own desktop windows; every other app has the contract
/// forced on it.
pub const TITLE_BAR_CONTRACT_BY_DEFAULT: &[&str] = &[
    // Chrome, its other channels and Chromium (asked for by the owner on 2026-12-06), which
    // get there themselves: see DESKTOP_CAPTION_APPS.
    "com.android.chrome",
    "com.chrome.beta",
    "com.chrome.canary",
    "com.chrome.dev",
    "org.chromium.chrome",
    // Firefox shows its tab strip on a large window, as a desktop browser does, but pads it by
    // its system bar insets (systemBars(), the caption bar's among them) and never asks for a
    // transparent caption, so under the unified title bar its tabs sit in a row of their own
    // below the band. With the contract forced its tabs share the band's row with the caption
    // buttons (asked for by the owner on 2026-11-30).
    "org.mozilla.firefox",
];

/// The apps that draw in the title bar by Android's desktop caption contract themselves, once
/// their windows get the insets Android's own desktop windows give: a caption bar inset whose
/// bounding rectangles are the host's icon cell and caption buttons, and no status bar inset.
/// When such an app draws in the title bar ([`draws_in_title_bar`]) its tasks get those insets
/// instead of having the contract forced, so the app asks for the transparent caption bar
/// background itself and marks its own controls.
///
/// Chrome (and Chromium, from the same source) decides at run time whether its window is a
/// desktop window, from its caption bar insets alone: it draws its tab strip in the caption bar
/// when the widest part of that bar its bounding rectangles leave free reaches the bar's bottom
/// edge in one piece. It counts a status bar inset as one more rectangle over the caption bar,
/// and a caption bar with no bounding rectangles as one with no free part, so with the status
/// bar inset DSA gives every other task (most apps lay their top bar out below it) its tab strip
/// stays in a row below the title bar. No feature flag or server setting gates it.
pub const DESKTOP_CAPTION_APPS: &[&str] = &[
    "com.android.chrome",
    "com.chrome.beta",
    "com.chrome.canary",
    "com.chrome.dev",
    "org.chromium.chrome",
];

/// The two parts of the least height of the title bar band over an app that draws its own
/// title bar, in dp at the density the task draws at: the tab strip of the apps of
/// [`DESKTOP_CAPTION_APPS`], and the padding they always keep above it.
///
/// Chrome lays its tab strip out `tab_strip_height` high (40 dp on a large screen, its
/// `values-sw600dp`) under a top padding that is the caption bar's height less that, but never
/// less than `tab_strip_reserved_top_padding` (2 dp), so its tab strip is never lower than 42 dp,
/// however low the caption bar. A band as high as the Windows caption is lower than that from
/// 100% on (58 px at 200%, 35.4 dp at 262 dpi): the window's icon and caption buttons, in the
/// band's middle, stood about 7 px above the tabs, and the lowest rows of the tab strip were out
/// of the band, where its gaps did not drag the window. A band as high as the tab strip leaves
/// Chrome's layout as it was and puts them in the middle of the tabs' row. Each part is turned
/// into pixels as Android turns a dimension ([`crate::compositor::caption::dp_to_pixels`]), so
/// the band is Chrome's tab strip to the pixel. The values are Chrome's: a change of them there
/// calls for a change here.
pub const APP_DRAWN_BAND_DP: [u32; 2] = [40, 2];

/// The apps that start below the title bar unless the user chose otherwise. None for now:
/// the unified title bar is the default for every app. An app found to need the switch (as
/// [`SYSTEM_SCALED_BY_DEFAULT`] lists the apps that need the system's scaling) is added here;
/// `dsa app-window` reports the list as `below_title_bar_by_default`.
pub const BELOW_TITLE_BAR_BY_DEFAULT: &[&str] = &[];

/// Whether the tasks of `package` draw in the title bar: the user's choice for the app
/// (`app`), else whether [`TITLE_BAR_CONTRACT_BY_DEFAULT`] lists it.
pub fn draws_in_title_bar(package: &str, app: Option<&AppWindowSettings>) -> bool {
    dsx_window::app_windows::draws_in_title_bar(&GUEST_MODEL, package, app)
}

/// The packages whose tasks draw in the title bar with the contract forced, sorted, each once:
/// what the guest is told as such. An app of [`DESKTOP_CAPTION_APPS`] is never among them
/// ([`desktop_caption_packages`]).
pub fn title_bar_contract_packages(apps: &[AppWindowSettings]) -> Vec<String> {
    dsx_window::app_windows::title_bar_contract_packages(&GUEST_MODEL, apps)
}

/// The packages whose tasks draw in the title bar by the desktop caption contract themselves,
/// sorted, each once: the apps of [`DESKTOP_CAPTION_APPS`] that draw in the title bar. Their
/// tasks get the caption bar insets of Android's own desktop windows.
pub fn desktop_caption_packages(apps: &[AppWindowSettings]) -> Vec<String> {
    dsx_window::app_windows::desktop_caption_packages(&GUEST_MODEL, apps)
}

/// Whether a task of `package` starts below the title bar: the user's choice for the app
/// (`app`), else whether [`BELOW_TITLE_BAR_BY_DEFAULT`] lists it.
pub fn starts_below_title_bar(package: &str, app: Option<&AppWindowSettings>) -> bool {
    dsx_window::app_windows::starts_below_title_bar(&GUEST_MODEL, package, app)
}

/// The packages whose tasks start below the title bar, sorted, each once: what the guest is
/// told, from the user's settings for every app (`apps`) and [`BELOW_TITLE_BAR_BY_DEFAULT`].
pub fn below_title_bar_packages(apps: &[AppWindowSettings]) -> Vec<String> {
    dsx_window::app_windows::below_title_bar_packages(&GUEST_MODEL, apps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(fixed_size: bool, start: Option<(u32, u32)>) -> AppWindowSettings {
        AppWindowSettings {
            package_name: "com.example.notes".into(),
            fixed_size,
            start_size_dp: start,
            ..AppWindowSettings::default()
        }
    }

    #[test]
    fn fr4_forced_follows_the_monitor_without_a_relaunch_where_the_guest_can() {
        const { assert!(crate::APP_MODEL.forced_density) };
        // Its window follows the monitor as app does, whatever the activity says.
        assert_eq!(
            DpiScaling::SystemForced.mode(&GUEST_MODEL, false),
            ScalingMode::App
        );
        assert_eq!(
            DpiScaling::SystemForced.mode(&GUEST_MODEL, true),
            ScalingMode::App
        );
        for handles in [false, true] {
            assert_eq!(
                DpiScaling::SystemForced.mode_on(&GUEST_MODEL, "com.example.notes", handles, true),
                ScalingMode::App
            );
        }
        // Its densities go out forced, and nothing else's ever does.
        assert!(DpiScaling::SystemForced.forced_on(&GUEST_MODEL, "com.example.notes", true));
        for scaling in [DpiScaling::Auto, DpiScaling::App, DpiScaling::System] {
            assert!(
                !scaling.forced_on(&GUEST_MODEL, "com.example.notes", true),
                "{scaling:?}"
            );
            assert!(
                !scaling.forced_on(&GUEST_MODEL, "com.google.android.youtube", true),
                "{scaling:?}"
            );
        }
    }

    #[test]
    fn fr4_the_guest_changes_nothing_for_auto_app_and_system() {
        for package in ["com.example.notes", "com.google.android.youtube"] {
            for handles in [false, true] {
                for scaling in [DpiScaling::Auto, DpiScaling::App, DpiScaling::System] {
                    for available in [false, true] {
                        assert_eq!(
                            scaling.mode_on(&GUEST_MODEL, package, handles, available),
                            scaling.mode_for(&GUEST_MODEL, package, handles),
                            "{scaling:?} {package} {handles} {available}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn fr4_youtube_scales_the_system_way_by_default() {
        let youtube = "com.google.android.youtube";
        assert!(SYSTEM_SCALED_BY_DEFAULT.contains(&youtube));
        assert_eq!(
            DpiScaling::default_for(&GUEST_MODEL, youtube),
            DpiScaling::System
        );
        assert_eq!(
            DpiScaling::Auto.resolved_for(&GUEST_MODEL, youtube),
            DpiScaling::System
        );
        // Even though YouTube says it handles a change of density.
        assert_eq!(
            DpiScaling::Auto.mode_for(&GUEST_MODEL, youtube, true),
            ScalingMode::System
        );
        // An app not on the list scales its own way: it takes each monitor's density if it
        // says it handles a change of density, and is scaled if not.
        assert_eq!(
            DpiScaling::default_for(&GUEST_MODEL, "com.example.notes"),
            DpiScaling::Auto
        );
        assert_eq!(
            DpiScaling::Auto.mode_for(&GUEST_MODEL, "com.example.notes", true),
            ScalingMode::App
        );
        assert_eq!(
            DpiScaling::Auto.mode_for(&GUEST_MODEL, "com.example.notes", false),
            ScalingMode::System
        );
        // Every entry is a package name, and none is there twice.
        for (i, package) in SYSTEM_SCALED_BY_DEFAULT.iter().enumerate() {
            assert!(crate::compositor::window_hosts::is_valid_package(package));
            assert!(!SYSTEM_SCALED_BY_DEFAULT[..i].contains(package));
        }
    }

    #[test]
    fn fr4_the_users_choice_wins_over_the_built_in_list() {
        let youtube = "com.google.android.youtube";
        assert_eq!(
            DpiScaling::App.resolved_for(&GUEST_MODEL, youtube),
            DpiScaling::App
        );
        assert_eq!(
            DpiScaling::App.mode_for(&GUEST_MODEL, youtube, true),
            ScalingMode::App
        );
        assert_eq!(
            DpiScaling::System.mode_for(&GUEST_MODEL, youtube, true),
            ScalingMode::System
        );
        assert_eq!(
            DpiScaling::SystemForced.mode_for(&GUEST_MODEL, youtube, true),
            DpiScaling::SystemForced.mode(&GUEST_MODEL, true)
        );
        // The list changes only what auto means: a choice for another app stays as it is.
        for scaling in [
            DpiScaling::App,
            DpiScaling::System,
            DpiScaling::SystemForced,
        ] {
            assert_eq!(
                scaling.resolved_for(&GUEST_MODEL, "com.example.notes"),
                scaling
            );
        }
    }

    #[test]
    fn fr22_the_apps_that_start_below_the_title_bar_are_the_ones_switched_on() {
        let app = |package: &str, below: Option<bool>| AppWindowSettings {
            package_name: package.into(),
            fixed_size: true,
            below_title_bar: below,
            ..AppWindowSettings::default()
        };
        assert_eq!(
            below_title_bar_packages(&[
                app("org.example.video", Some(true)),
                app("com.example.notes", None),
                app("com.example.mail", Some(false)),
                app("com.example.player", Some(true)),
            ]),
            vec![
                "com.example.player".to_string(),
                "org.example.video".to_string()
            ]
        );
        assert!(below_title_bar_packages(&[]).is_empty());
        // No app starts below the title bar on DSA's own choice for now; every entry such a
        // list would hold is a package name, there once.
        for (i, package) in BELOW_TITLE_BAR_BY_DEFAULT.iter().enumerate() {
            assert!(crate::compositor::window_hosts::is_valid_package(package));
            assert!(!BELOW_TITLE_BAR_BY_DEFAULT[..i].contains(package));
        }
    }

    #[test]
    fn fr22_firefox_has_the_title_bar_contract_forced_by_default() {
        let firefox = "org.mozilla.firefox";
        assert!(TITLE_BAR_CONTRACT_BY_DEFAULT.contains(&firefox));
        assert!(draws_in_title_bar(firefox, None));
        // YouTube's app bar is the "below the title bar" switch's job: it is not on the list.
        assert!(!draws_in_title_bar("com.google.android.youtube", None));
        assert!(!draws_in_title_bar("com.example.notes", None));
        // With no settings at all the guest is told to force it on Firefox alone.
        assert_eq!(title_bar_contract_packages(&[]), vec![firefox.to_string()]);
        // Every entry is a package name, and none is there twice.
        for (i, package) in TITLE_BAR_CONTRACT_BY_DEFAULT.iter().enumerate() {
            assert!(crate::compositor::window_hosts::is_valid_package(package));
            assert!(!TITLE_BAR_CONTRACT_BY_DEFAULT[..i].contains(package));
        }
    }

    #[test]
    fn fr22_chrome_draws_in_the_title_bar_by_its_own_contract_by_default() {
        let chrome = "com.android.chrome";
        // Chrome is on the list and draws in the title bar unless the user says otherwise.
        assert!(TITLE_BAR_CONTRACT_BY_DEFAULT.contains(&chrome));
        assert!(draws_in_title_bar(chrome, None));
        // It gets there by the contract itself: the guest gives its tasks the desktop caption
        // insets, and never forces the contract on it.
        let desktop: Vec<String> = DESKTOP_CAPTION_APPS.iter().map(|p| p.to_string()).collect();
        let mut sorted = desktop.clone();
        sorted.sort();
        assert_eq!(desktop_caption_packages(&[]), sorted);
        assert!(desktop_caption_packages(&[]).contains(&chrome.to_string()));
        assert!(!title_bar_contract_packages(&[]).contains(&chrome.to_string()));
        // Every app that gets there itself is on the list, so it draws there by default, and
        // is a package name.
        for package in DESKTOP_CAPTION_APPS {
            assert!(TITLE_BAR_CONTRACT_BY_DEFAULT.contains(package));
            assert!(crate::compositor::window_hosts::is_valid_package(package));
        }
        // The user's choice wins: off for Chrome takes it out of both lists the guest hears,
        // so its window is the unified title bar with its tabs in a row below, as before.
        let off = AppWindowSettings {
            package_name: chrome.into(),
            title_bar_contract: Some(false),
            ..AppWindowSettings::default()
        };
        assert!(!draws_in_title_bar(chrome, Some(&off)));
        assert!(!desktop_caption_packages(std::slice::from_ref(&off)).contains(&chrome.to_string()));
        assert!(
            !title_bar_contract_packages(std::slice::from_ref(&off)).contains(&chrome.to_string())
        );
        assert!(!off.is_default());
        assert_eq!(
            AppWindowSettings::from_wire(&GUEST_MODEL, &off.to_wire(&GUEST_MODEL)),
            off
        );
        // An app the user turns on that is not known to get there itself is forced.
        let browser = AppWindowSettings {
            package_name: "org.example.browser".into(),
            title_bar_contract: Some(true),
            ..AppWindowSettings::default()
        };
        assert!(title_bar_contract_packages(std::slice::from_ref(&browser))
            .contains(&"org.example.browser".to_string()));
        assert!(!desktop_caption_packages(std::slice::from_ref(&browser))
            .contains(&"org.example.browser".to_string()));
        // On for Chrome is the list's own choice: no entry is kept.
        let on = AppWindowSettings {
            package_name: chrome.into(),
            ..AppWindowSettings::default()
        };
        assert!(on.to_wire(&GUEST_MODEL).title_bar_contract);
        assert!(on.is_default());
    }

    #[test]
    fn fr22_the_users_choice_wins_over_the_built_in_title_bar_contract_list() {
        let app = |package: &str, contract: Option<bool>| AppWindowSettings {
            package_name: package.into(),
            fixed_size: true,
            title_bar_contract: contract,
            ..AppWindowSettings::default()
        };
        let firefox_off = app("org.mozilla.firefox", Some(false));
        assert!(!draws_in_title_bar(
            "org.mozilla.firefox",
            Some(&firefox_off)
        ));
        // Settings of another kind leave the list's choice as it is.
        let firefox_resized = app("org.mozilla.firefox", None);
        assert!(draws_in_title_bar(
            "org.mozilla.firefox",
            Some(&firefox_resized)
        ));
        assert_eq!(
            title_bar_contract_packages(&[
                firefox_off.clone(),
                app("org.example.browser", Some(true)),
                app("com.example.notes", None),
            ]),
            vec!["org.example.browser".to_string()]
        );
        assert_eq!(
            title_bar_contract_packages(&[firefox_resized, app("com.example.mail", Some(false)),]),
            vec!["org.mozilla.firefox".to_string()]
        );
        // Off for Firefox is a choice of its own, and survives the wire and the stored file.
        assert!(!firefox_off.is_default());
        assert!(!firefox_off.to_wire(&GUEST_MODEL).title_bar_contract);
        assert_eq!(
            AppWindowSettings::from_wire(&GUEST_MODEL, &firefox_off.to_wire(&GUEST_MODEL)),
            firefox_off
        );
        // On for Firefox is the list's own choice: the wire says on, and no entry is kept.
        let firefox = AppWindowSettings {
            package_name: "org.mozilla.firefox".into(),
            ..AppWindowSettings::default()
        };
        assert!(firefox.to_wire(&GUEST_MODEL).title_bar_contract);
        assert_eq!(
            AppWindowSettings::from_wire(&GUEST_MODEL, &firefox.to_wire(&GUEST_MODEL)),
            firefox
        );
        assert!(firefox.is_default());
    }

    #[test]
    fn fr30_the_title_bar_contract_switch_is_stored_with_the_other_window_settings() {
        let on = AppWindowSettings {
            title_bar_contract: Some(true),
            ..notes(false, None)
        };
        // On is an entry of its own, and survives the wire and the stored file.
        assert!(!on.is_default());
        assert!(on.to_wire(&GUEST_MODEL).title_bar_contract);
        assert_eq!(
            AppWindowSettings::from_wire(&GUEST_MODEL, &on.to_wire(&GUEST_MODEL)),
            on
        );
        let stored = serde_json::to_string(&on).unwrap();
        assert_eq!(
            serde_json::from_str::<AppWindowSettings>(&stored).unwrap(),
            on
        );
        assert!(draws_in_title_bar("com.example.notes", Some(&on)));
        // Off is the default for an app off the list: no entry, nothing on the wire, nothing in
        // the file.
        let off = notes(false, None);
        assert!(off.is_default());
        assert!(!off.to_wire(&GUEST_MODEL).title_bar_contract);
        assert_eq!(
            AppWindowSettings::from_wire(&GUEST_MODEL, &off.to_wire(&GUEST_MODEL)),
            off
        );
        assert!(!serde_json::to_string(&off)
            .unwrap()
            .contains("title_bar_contract"));
        // Turned off again, the app's entry goes with it.
        let list = replace(&[], on.clone()).unwrap();
        assert_eq!(list, vec![on]);
        assert!(replace(&list, off).unwrap().is_empty());
        // Settings stored before the switch existed follow the list.
        let old: AppWindowSettings =
            serde_json::from_str(r#"{"package_name":"org.mozilla.firefox","fixed_size":true}"#)
                .unwrap();
        assert_eq!(old.title_bar_contract, None);
        assert!(draws_in_title_bar("org.mozilla.firefox", Some(&old)));
        let old_notes: AppWindowSettings =
            serde_json::from_str(r#"{"package_name":"com.example.notes","fixed_size":true}"#)
                .unwrap();
        assert!(!draws_in_title_bar("com.example.notes", Some(&old_notes)));
    }
}
