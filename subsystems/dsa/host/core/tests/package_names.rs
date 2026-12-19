//! Which names are Android package names that may name an app's files, as the window code asks
//! ([`is_valid_package`]). The rule is Android's part and the host's reserved device names
//! together; these are the answers the one function gave before the two were split.

use dsa_host_core::compositor::window_hosts::{is_valid_package, SYSTEM_PACKAGE};

#[test]
fn nfr12_package_names_are_judged_as_before_the_split() {
    let cases: &[(&str, bool)] = &[
        // Not package names.
        ("", false),
        ("..\\evil", false),
        ("a..b", false),
        ("com.example/x", false),
        ("C:\\x", false),
        ("settings", false),
        ("1password.app", false),
        ("BootSplash", false),
        // A first part some hosts keep for a device.
        ("con.example", false),
        ("COM1.x", false),
        ("nul.app", false),
        ("Aux.app", false),
        ("prn.app", false),
        ("lpt9.app", false),
        ("com0.app", false),
        // Package names.
        ("com.android.settings", true),
        ("org.example_2.app", true),
        ("com.example.app1", true),
        ("com.example.notes", true),
        ("com.google.android.youtube", true),
        ("com.android.chrome", true),
        ("org.mozilla.firefox", true),
        ("com10.app", true),
        ("console.app", true),
        // Android's own package, the one name of a single part.
        ("android", true),
    ];
    for (name, valid) in cases {
        assert_eq!(is_valid_package(name), *valid, "{name:?}");
    }
    assert!(is_valid_package(SYSTEM_PACKAGE));
    // The longest name is 255 bytes.
    let longest = format!("a.{}", "b".repeat(253));
    assert!(is_valid_package(&longest));
    assert!(!is_valid_package(&format!("{longest}c")));
}
