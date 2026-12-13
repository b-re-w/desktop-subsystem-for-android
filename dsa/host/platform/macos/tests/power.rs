//! The Mac's sleep and memory pressure, as the agent's power hub hands them to each Android.
//! The Mac's own power sources and messages are read in the shared device layer, which only
//! macOS builds.
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use dsa_host_core::power::{PowerHub, SLEEP_WAIT};
use dsa_host_macos::power::{sleep_event, SYSTEM_HAS_POWERED_ON, SYSTEM_WILL_SLEEP};

#[test]
fn fr10_the_macs_sleep_waits_for_the_guests_at_most_two_seconds() {
    assert_eq!(SLEEP_WAIT, Duration::from_secs(2));
    // With no Android running, the Mac's sleep is not held at all.
    let hub = PowerHub::new(dsa_host_core::IDENTITY.guest);
    let started = Instant::now();
    assert!(hub.on_sleep_event(sleep_event(SYSTEM_WILL_SLEEP).unwrap()));
    assert!(hub.on_sleep_event(sleep_event(SYSTEM_HAS_POWERED_ON).unwrap()));
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn nfr2_the_macs_memory_pressure_reaches_the_hub_only_when_it_changes() {
    use dsa_host_macos::power::{memory_low_at, PRESSURE_NORMAL, PRESSURE_WARN};
    let hub = PowerHub::new(dsa_host_core::IDENTITY.guest);
    let mut low = false;
    for level in [PRESSURE_NORMAL, PRESSURE_WARN, PRESSURE_WARN] {
        low = memory_low_at(level, low);
        hub.update_memory(low);
    }
    assert!(hub.memory_low());
    low = memory_low_at(PRESSURE_NORMAL, low);
    hub.update_memory(low);
    assert!(!hub.memory_low());
}
