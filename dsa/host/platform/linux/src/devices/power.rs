//! The computer's power, as the user's Android sees it: the shared device layer's
//! ([`dsx_hal::power::host`]), handing every reading to the service's
//! [`dsa_host_core::power::PowerHub`], which owns the sessions. What stays here names Android
//! and DSA for the shared layer's log and for the sleep delay logind lists.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;

use dsa_host_core::power::PowerHub;

pub use dsx_hal::power::host::*;

/// The kernel's memory pressure trigger: wake when some task waits for memory for 70 ms (in
/// microseconds) within a window of a second, as lmkd, Android's low memory killer, does.
pub const PSI_TRIGGER: &str = "some 70000 1000000";

/// Follows the computer's power and memory, handing both to `hub`, until `stop` is set
/// ([`dsx_hal::power::host::follow`]).
pub fn follow(hub: Arc<PowerHub>, stop: Arc<AtomicBool>) {
    dsx_hal::power::host::follow(hub, dsa_host_core::IDENTITY.guest, PSI_TRIGGER, stop);
}

/// Hands logind's sleep and wake to `hub`, holding the sleep delay in DSA's name
/// ([`dsx_hal::power::host::watch_sleep`]).
pub fn watch_sleep(hub: Arc<PowerHub>) -> Result<thread::JoinHandle<()>, String> {
    dsx_hal::power::host::watch_sleep(hub, dsa_host_core::IDENTITY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::power::SleepEvent;
    use std::time::Duration;

    #[test]
    fn nfr3_the_memory_wakes_on_the_kernels_pressure_trigger_not_a_timer() {
        // A stall of 70 ms within a second, as psi.rst's trigger format has it.
        assert_eq!(PSI_TRIGGER, "some 70000 1000000");
        let fields: Vec<&str> = PSI_TRIGGER.split(' ').collect();
        assert_eq!(fields[0], "some");
        let (stall, window): (u64, u64) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
        assert!(stall < window);
        // The kernel takes windows from 500 ms to 10 s.
        assert!((500_000..=10_000_000).contains(&window));
    }

    #[test]
    fn fr10_battery_saver_caps_the_guest_refresh_rate_with_the_power_saver_profile() {
        use dsa_host_core::guest_refresh::refresh_rate;
        assert!(is_power_saver_profile("power-saver"));
        assert!(!is_power_saver_profile("balanced"));
        assert!(!is_power_saver_profile("performance"));
        let saver = from_upower(false, false, 0.0, 0, is_power_saver_profile("power-saver"));
        assert_eq!(refresh_rate(120, saver.power_saver), 60);
        let balanced = from_upower(false, false, 0.0, 0, is_power_saver_profile("balanced"));
        assert_eq!(refresh_rate(120, balanced.power_saver), 120);
    }

    #[test]
    fn fr10_linuxs_sleep_waits_for_the_guests_at_most_two_seconds() {
        assert!(SLEEP_WAIT <= Duration::from_secs(2), "{SLEEP_WAIT:?}");
        // The wait logind's PrepareForSleep starts is the shared one: with no Android running
        // it does not hold the sleep at all.
        let hub = PowerHub::new(dsa_host_core::IDENTITY.guest);
        let started = std::time::Instant::now();
        assert!(hub.on_sleep_event(SleepEvent::Sleeping));
        assert!(hub.on_sleep_event(SleepEvent::Woke));
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}
