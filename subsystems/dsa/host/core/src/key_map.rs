//! Keyboard to touch mapping (the shared core's), for Android's apps: the package rule a map's
//! app must meet and the names DSA's key map files and messages carry ([`KEY_MAPS`]).
//!
//! The service keeps the maps beside the user's other game settings
//! ([`crate::games::GameSettings`]).

use crate::IDENTITY;

pub use dsx_window::key_map::*;

/// What the first line of an exported map says it is.
pub const EXPORT_FORMAT: &str = "dsa-key-map";

/// What DSA gives its key maps: Android, whose package rule a map's app must meet, the export
/// format's name, DSA's short name and its command that presses keys in a window.
pub const KEY_MAPS: KeyMapModel = KeyMapModel {
    guest: &crate::GUEST_MODEL,
    format: EXPORT_FORMAT,
    product: IDENTITY.short,
    key_command: "dsa key",
};

/// DSA's key maps, as the key map windows take them.
#[derive(Debug, Clone, Copy)]
pub struct AndroidKeyMaps;

impl KeyMapOwner for AndroidKeyMaps {
    fn model() -> &'static KeyMapModel {
        &KEY_MAPS
    }
}

/// The current profile of a map as a DSA key map file ([`dsx_window::key_map::export`]).
pub fn export(map: &KeyMap) -> String {
    dsx_window::key_map::export(&KEY_MAPS, map)
}

/// The profile `name` of `map` as a DSA key map file.
pub fn export_profile(map: &KeyMap, name: &str) -> Result<String, String> {
    dsx_window::key_map::export_profile(&KEY_MAPS, map, name)
}

/// The profile a DSA key map file holds, checked as the service checks a map, and how many
/// controls it left out ([`dsx_window::key_map::import`]).
pub fn import(text: &str) -> Result<(KeyMap, usize), String> {
    dsx_window::key_map::import(&KEY_MAPS, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game_map() -> KeyMap {
        KeyMap {
            package_name: "com.example.game".into(),
            on: true,
            controls: vec![KeyControl {
                keys: vec![crate::keys::keycode::SPACE],
                ..KeyControl::new(ControlKind::Tap, 0.5, 0.5)
            }],
            ..KeyMap::default()
        }
    }

    #[test]
    fn fr42_a_dsa_key_map_file_says_what_it_is_as_before() {
        let map = game_map();
        let text = export(&map);
        assert!(text.contains("\"format\": \"dsa-key-map\""));
        assert_eq!(import(&text).unwrap(), (map.clone(), 0));
        assert_eq!(
            import(&text.replace("dsa-key-map", "something-else")).unwrap_err(),
            "this file holds \"something-else\", not a DSA key map"
        );
        assert!(import("{}")
            .unwrap_err()
            .starts_with("this is not a DSA key map file: "));
        assert_eq!(
            import(&text.replace("\"version\": 2", "\"version\": 9")).unwrap_err(),
            "this key map file is of version 9; this DSA reads versions 1 to 2"
        );
    }

    #[test]
    fn fr42_a_map_of_no_android_package_is_refused_as_before() {
        let map = KeyMap {
            package_name: "not a package".into(),
            ..game_map()
        };
        assert_eq!(
            map.checked(&crate::GUEST_MODEL).unwrap_err(),
            "\"not a package\" is not an Android package name"
        );
        // Android's own package is one.
        let system = KeyMap {
            package_name: "android".into(),
            ..game_map()
        };
        assert!(system.checked(&crate::GUEST_MODEL).is_ok());
    }
}
