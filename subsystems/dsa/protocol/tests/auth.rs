//! The boot secret's way to Android.

use dsa_protocol::auth::{bootconfig_entry, secret_from_bootconfig, BootSecret};

#[test]
fn pr6_the_secret_round_trips_through_the_guest_bootconfig() {
    let original = BootSecret::generate().unwrap();
    assert_ne!(
        original,
        BootSecret::generate().unwrap(),
        "each session gets a new secret"
    );
    let bootconfig = format!(
        "androidboot.hardware = \"cutf_cvm\"\n{}androidboot.slot_suffix = \"_a\"\n",
        bootconfig_entry(&original)
    );
    assert_eq!(secret_from_bootconfig(&bootconfig), Some(original.clone()));
    assert_eq!(secret_from_bootconfig("androidboot.x = \"1\"\n"), None);
    // Android turns androidboot.* into properties every app can read.
    assert!(!bootconfig_entry(&original).starts_with("androidboot."));
    // Nor does it show up in a log by accident.
    assert!(!format!("{original:?}").contains(&original.to_hex()));
}
