//! How `dsa key` reads the keys it is told to press. The rules are the shared core's
//! (`dsx_window::keys`); these tests hold them to what the command promises.

use dsa_host_core::keys::{key_by_name, keycode, parse_key_names};

#[test]
fn fr44_dsa_key_reads_key_names_in_any_case() {
    for (name, code) in [
        ("W", keycode::letter('w').unwrap()),
        ("w", keycode::letter('w').unwrap()),
        ("7", keycode::digit(7).unwrap()),
        ("Space", keycode::SPACE),
        ("SPACE", keycode::SPACE),
        ("Up", keycode::DPAD_UP),
        ("left", keycode::DPAD_LEFT),
        ("Esc", keycode::ESCAPE),
        ("Backspace", keycode::DEL),
        ("Delete", keycode::FORWARD_DEL),
        ("f5", keycode::function(5).unwrap()),
        ("Ctrl", keycode::CTRL_LEFT),
        ("RCtrl", keycode::CTRL_RIGHT),
        ("Win", keycode::META_LEFT),
        ("/", keycode::SLASH),
        ("Num4", keycode::numpad_digit(4).unwrap()),
        ("Num+", keycode::NUMPAD_ADD),
    ] {
        assert_eq!(key_by_name(name), Some(code), "{name}");
    }
    for unknown in ["", "F13", "Num10", "Shiftt", "ab"] {
        assert_eq!(key_by_name(unknown), None, "{unknown:?}");
    }
}

#[test]
fn fr44_dsa_key_joins_keys_pressed_together_with_plus() {
    let c = keycode::letter('c').unwrap();
    let w = keycode::letter('w').unwrap();
    assert_eq!(
        parse_key_names(&["Ctrl+C"]),
        Ok(vec![keycode::CTRL_LEFT, c])
    );
    // Several words are pressed together too; a key named twice is pressed once.
    assert_eq!(
        parse_key_names(&["shift+w", "Space", "W"]),
        Ok(vec![keycode::SHIFT_LEFT, w, keycode::SPACE])
    );
    assert_eq!(
        parse_key_names(&["Ctrl+Num+"]),
        Ok(vec![keycode::CTRL_LEFT, keycode::NUMPAD_ADD])
    );
}

#[test]
fn fr44_dsa_key_refuses_an_unknown_name_listing_the_names_there_are() {
    let why = parse_key_names(&["Ctrl+Jump"]).unwrap_err();
    assert!(why.contains("\"Jump\""), "{why}");
    assert!(why.contains("Space") && why.contains("F1 to F12"), "{why}");
    assert!(parse_key_names(&["Ctrl+"]).is_err());
    assert!(parse_key_names(&[]).is_err());
    let many: Vec<String> = ('a'..='q').map(String::from).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert!(parse_key_names(&many).is_err(), "more than can be held");
}
