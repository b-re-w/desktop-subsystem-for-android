//! The computer's power as Windows reports it, handed to every Android the service runs.

#[test]
fn fr10_the_hosts_sleep_with_no_android_running_does_not_wait() {
    use dsa_host_windows::power::{on_sleep_event, SleepEvent};
    let hub = dsa_host_core::power::PowerHub::new();
    let started = std::time::Instant::now();
    on_sleep_event(&hub, SleepEvent::Sleeping);
    on_sleep_event(&hub, SleepEvent::Woke);
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
}

#[cfg(windows)]
#[test]
fn fr10_the_service_can_follow_this_computers_sleep() {
    let hub = std::sync::Arc::new(dsa_host_core::power::PowerHub::new());
    let watch = dsa_host_windows::power::watch_sleep(hub).expect("the registration");
    drop(watch);
}

#[cfg(windows)]
#[test]
fn nfr3_the_service_hears_this_computers_power_without_reading_it_again() {
    let hub = std::sync::Arc::new(dsa_host_core::power::PowerHub::new());
    let watch = dsa_host_windows::power::watch_power(hub, None).expect("the registrations");
    drop(watch);
}

#[cfg(windows)]
#[test]
fn fr10_energy_saver_on_windows_11_24h2_is_battery_saver_in_the_guest() {
    use dsa_host_core::guest_refresh::refresh_rate;
    use dsa_host_core::power::PowerState;
    use dsa_host_windows::power::{from_system_status, PowerSetting, PowerSettings};
    let read = from_system_status(1, 128, 255, 0);

    // Before any notification the read flag stands.
    let mut settings = PowerSettings::default();
    assert!(!settings.apply(read).power_saver);
    assert!(
        settings
            .apply(from_system_status(1, 128, 255, 1))
            .power_saver
    );

    // Windows before 11 24H2: battery saver.
    settings.take(PowerSetting::BatterySaver(true));
    assert!(settings.apply(read).power_saver);

    // Windows 11 24H2: energy saver wins over the older setting, which it keeps for old
    // programs, at either level.
    settings.take(PowerSetting::EnergySaver(0));
    assert!(!settings.apply(read).power_saver);
    settings.take(PowerSetting::EnergySaver(1));
    assert!(settings.apply(read).power_saver);
    settings.take(PowerSetting::EnergySaver(2));
    let state = settings.apply(read);
    assert!(state.power_saver);
    assert_eq!(refresh_rate(120, state.power_saver), 60);

    // The rest comes from the read, which alone says whether a battery charges.
    settings.take(PowerSetting::AcPower(false));
    settings.take(PowerSetting::BatteryPercent(3));
    let charging = from_system_status(1, 8, 40, 0);
    assert_eq!(
        settings.apply(charging),
        PowerState {
            power_saver: true,
            ..charging
        }
    );
}
