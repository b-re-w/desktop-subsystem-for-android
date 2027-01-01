//! The firewall's rules for the program of a guest's processes. The rules themselves are made
//! and removed only by a subsystem's installer, whose own test checks them on a computer made
//! for it: nothing here changes this computer's firewall.
#![cfg(windows)]

use std::path::Path;

use dsx_setup::firewall::{action, names_program, profile, Network};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    NET_FW_ACTION_ALLOW, NET_FW_ACTION_BLOCK, NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE,
    NET_FW_PROFILE2_PUBLIC,
};

#[test]
fn fr28_private_networks_are_allowed_and_every_other_kind_is_blocked() {
    let action = |of_profile| {
        let of: Vec<_> = (Network::ALL.into_iter())
            .filter(|n| profile(*n) == of_profile)
            .collect();
        assert_eq!(of.len(), 1, "one rule for each kind of network");
        action(of[0])
    };
    assert_eq!(action(NET_FW_PROFILE2_PRIVATE), NET_FW_ACTION_ALLOW);
    assert_eq!(action(NET_FW_PROFILE2_PUBLIC), NET_FW_ACTION_BLOCK);
    assert_eq!(action(NET_FW_PROFILE2_DOMAIN), NET_FW_ACTION_BLOCK);
}

#[test]
fn fr28_the_programs_rules_are_found_however_they_name_it() {
    let windows = std::env::var("SystemRoot").unwrap();
    let program = Path::new(&windows).join("dsa-process.exe");
    let whole = program.to_string_lossy().into_owned();
    for rule in [
        whole.clone(),
        // As Windows writes the rules it makes when it asks, and as its console does.
        whole.to_lowercase(),
        whole.to_uppercase(),
        r"%SystemRoot%\dsa-process.exe".into(),
    ] {
        assert!(names_program(&rule, &program), "{rule}");
    }
    for rule in [
        // A rule for every program names none.
        "",
        "dsa-process.exe",
        r"%SystemRoot%\System32\dsa-process.exe",
        r"%SystemRoot%\dsa-process.exe.bak",
    ] {
        assert!(!names_program(rule, &program), "{rule}");
    }
}
