//! The computer's power as Windows reports it, as the guest's battery state.
#![cfg(windows)]

use dsx_hal::power::host::from_system_status;
use dsx_hal::power::PowerState;

#[test]
fn fr10_a_laptop_on_battery_is_a_discharging_battery_at_its_charge() {
    assert_eq!(
        from_system_status(0, 1, 57, 0),
        PowerState {
            ac_online: false,
            battery_present: true,
            battery_percent: 57,
            charging: false,
            power_saver: false,
        }
    );
}

#[test]
fn fr10_a_charging_laptop_is_on_ac_power_and_charging() {
    let state = from_system_status(1, 8, 40, 0);
    assert!(state.ac_online && state.charging && state.battery_present);
    assert_eq!(state.battery_percent, 40);
    // Windows may not know the AC line while it knows the battery charges.
    assert!(from_system_status(255, 8, 40, 0).ac_online);
}

#[test]
fn fr10_battery_saver_on_the_host_is_battery_saver_in_the_guest() {
    assert!(from_system_status(0, 2, 15, 1).power_saver);
    assert!(from_system_status(1, 128, 255, 1).power_saver);
}

#[test]
fn fr10_a_desktop_without_a_battery_is_a_full_battery_on_ac_power() {
    assert_eq!(from_system_status(1, 128, 255, 0), PowerState::MAINS_ONLY);
    // A battery Windows cannot read counts as none.
    assert_eq!(from_system_status(255, 255, 255, 0), PowerState::MAINS_ONLY);
}

#[test]
fn fr10_an_unknown_charge_reads_as_full() {
    assert_eq!(from_system_status(1, 1, 255, 0).battery_percent, 100);
}

#[test]
fn fr10_this_computers_power_can_be_read() {
    assert!(dsx_hal::power::host::read().is_some());
}

#[test]
fn fr10_windows_suspend_and_resume_notifications_are_the_hosts_sleep() {
    use dsx_hal::power::host::sleep_event;
    use dsx_hal::power::SleepEvent;
    assert_eq!(sleep_event(0x4), Some(SleepEvent::Sleeping));
    assert_eq!(sleep_event(0x12), Some(SleepEvent::Woke));
    assert_eq!(sleep_event(0x7), Some(SleepEvent::Woke));
    // A power status or setting change is not sleep.
    assert_eq!(sleep_event(0xA), None);
    assert_eq!(sleep_event(0x8013), None);
}

/// A `POWERBROADCAST_SETTING` as Windows lays it out: the GUID, the data's length, the data.
fn broadcast(guid: u128, value: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&((guid >> 96) as u32).to_le_bytes());
    bytes.extend_from_slice(&((guid >> 80) as u16).to_le_bytes());
    bytes.extend_from_slice(&((guid >> 64) as u16).to_le_bytes());
    bytes.extend_from_slice(&(guid as u64).to_be_bytes());
    bytes.extend_from_slice(&4u32.to_le_bytes());
    bytes.extend_from_slice(&value.to_le_bytes());
    bytes
}

#[test]
fn nfr3_fr10_power_setting_notifications_are_decoded() {
    use dsx_hal::power::host::{
        decode_setting, PowerSetting, GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING,
        GUID_ENERGY_SAVER_STATUS, GUID_POWER_SAVING_STATUS,
    };
    assert_eq!(
        decode_setting(&broadcast(GUID_ACDC_POWER_SOURCE, 0)),
        Some(PowerSetting::AcPower(true))
    );
    // On battery, and on a short-term source such as a UPS.
    assert_eq!(
        decode_setting(&broadcast(GUID_ACDC_POWER_SOURCE, 1)),
        Some(PowerSetting::AcPower(false))
    );
    assert_eq!(
        decode_setting(&broadcast(GUID_ACDC_POWER_SOURCE, 2)),
        Some(PowerSetting::AcPower(false))
    );
    assert_eq!(
        decode_setting(&broadcast(GUID_BATTERY_PERCENTAGE_REMAINING, 57)),
        Some(PowerSetting::BatteryPercent(57))
    );
    assert_eq!(
        decode_setting(&broadcast(GUID_POWER_SAVING_STATUS, 1)),
        Some(PowerSetting::BatterySaver(true))
    );
    assert_eq!(
        decode_setting(&broadcast(GUID_ENERGY_SAVER_STATUS, 2)),
        Some(PowerSetting::EnergySaver(2))
    );
}

#[test]
fn nfr3_the_guids_match_the_windows_sdk() {
    use dsx_hal::power::host::{
        GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING, GUID_ENERGY_SAVER_STATUS,
        GUID_POWER_SAVING_STATUS,
    };
    // As winnt.h of the Windows SDK 10.0.26100 writes them.
    let first = |guid: u128| broadcast(guid, 0)[..16].to_vec();
    assert_eq!(
        first(GUID_ACDC_POWER_SOURCE),
        [
            0x59, 0x9a, 0x3e, 0x5d, 0xd5, 0xe9, 0x00, 0x4b, 0xa6, 0xbd, 0xff, 0x34, 0xff, 0x51,
            0x65, 0x48
        ]
    );
    assert_eq!(
        first(GUID_BATTERY_PERCENTAGE_REMAINING),
        [
            0x41, 0x80, 0xad, 0xa7, 0x5a, 0xb4, 0xae, 0x4c, 0x87, 0xa3, 0xee, 0xcb, 0xb4, 0x68,
            0xa9, 0xe1
        ]
    );
    assert_eq!(
        first(GUID_POWER_SAVING_STATUS),
        [
            0xc0, 0x58, 0x09, 0xe0, 0x13, 0xc2, 0xce, 0x4a, 0xac, 0x77, 0xfe, 0xcc, 0xed, 0x2e,
            0xee, 0xa5
        ]
    );
    assert_eq!(
        first(GUID_ENERGY_SAVER_STATUS),
        [
            0x00, 0x84, 0x0e, 0x55, 0x9b, 0xe2, 0xd4, 0x41, 0xa7, 0x16, 0x44, 0x66, 0x55, 0x44,
            0x00, 0x00
        ]
    );
}

#[test]
fn nfr3_a_setting_this_does_not_follow_or_short_data_is_nothing() {
    use dsx_hal::power::host::{decode_setting, GUID_BATTERY_PERCENTAGE_REMAINING};
    // GUID_LIDSWITCH_STATE_CHANGE.
    assert_eq!(
        decode_setting(&broadcast(0xba3e0f4d_b817_4094_a2d1_d56379e6a0f3, 1)),
        None
    );
    let mut short = broadcast(GUID_BATTERY_PERCENTAGE_REMAINING, 57);
    short.truncate(22);
    assert_eq!(decode_setting(&short), None);
    assert_eq!(decode_setting(&[]), None);
    // A length that says more than there is.
    let mut long = broadcast(GUID_BATTERY_PERCENTAGE_REMAINING, 57);
    long[16..20].copy_from_slice(&64u32.to_le_bytes());
    assert_eq!(decode_setting(&long), None);
}

#[test]
fn nfr2_each_power_settings_notification_gives_the_value_the_status_read_gave() {
    use dsx_hal::power::host::{
        decode_setting, PowerSettings, GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING,
        GUID_ENERGY_SAVER_STATUS, GUID_POWER_SAVING_STATUS,
    };
    // A laptop on battery at 57%, with the saver as the status read says.
    let read = |saver: u8| from_system_status(0, 1, 57, saver);
    let after = |guid: u128, value: u32, read_now: PowerState| {
        let mut settings = PowerSettings::default();
        settings.take(decode_setting(&broadcast(guid, value)).expect("a setting this follows"));
        settings.apply(read_now)
    };
    // The power source and the charge: the notification reads the status again, so the
    // state is the one the status read gives.
    assert_eq!(after(GUID_ACDC_POWER_SOURCE, 1, read(0)), read(0));
    assert_eq!(
        after(GUID_BATTERY_PERCENTAGE_REMAINING, 57, read(0)),
        read(0)
    );
    assert_eq!(
        after(GUID_ACDC_POWER_SOURCE, 0, from_system_status(1, 8, 57, 0)),
        from_system_status(1, 8, 57, 0)
    );
    // Battery saver before Windows 11 24H2: the same as the status read's flag.
    assert_eq!(after(GUID_POWER_SAVING_STATUS, 1, read(1)), read(1));
    assert_eq!(after(GUID_POWER_SAVING_STATUS, 0, read(0)), read(0));
    // Energy saver from 24H2, whose level the status read's flag does not follow.
    assert!(after(GUID_ENERGY_SAVER_STATUS, 1, read(0)).power_saver);
    assert!(after(GUID_ENERGY_SAVER_STATUS, 2, read(0)).power_saver);
    assert!(!after(GUID_ENERGY_SAVER_STATUS, 0, read(1)).power_saver);
}

#[test]
fn nfr2_the_memory_wait_has_no_timeout() {
    assert_eq!(
        dsx_hal::power::host::MEMORY_WAIT_TIMEOUT,
        windows_sys::Win32::System::Threading::INFINITE
    );
    assert_eq!(dsx_hal::power::host::MEMORY_WAIT_TIMEOUT, u32::MAX);
}

#[test]
fn nfr2_a_moment_ends_the_memory_wait_and_the_stop_ends_it_for_good() {
    use dsx_hal::power::{HostMemorySource, MemorySignal, MemoryWake};
    use std::sync::Arc;
    let memory =
        Arc::new(dsx_hal::power::host::WindowsMemory::new("the guest").expect("the event"));
    memory.moment();
    assert_eq!(memory.wait(MemorySignal::Low), Some(MemoryWake::Moment));
    let total_and_available = memory.read().expect("this computer's memory");
    assert!(total_and_available.0 >= total_and_available.1);

    // A wait in progress ends when the stop comes, however long it has waited.
    let waiting = {
        let memory = Arc::clone(&memory);
        std::thread::spawn(move || memory.wait(MemorySignal::Low))
    };
    std::thread::sleep(std::time::Duration::from_millis(200));
    memory.stop();
    let ended = waiting.join().unwrap();
    // A runner whose memory is low by Windows' measure ends the wait with that instead.
    assert!(
        ended.is_none() || ended == Some(MemoryWake::Signaled(MemorySignal::Low)),
        "{ended:?}"
    );
    assert_eq!(memory.wait(MemorySignal::Low), None);
}

/// Where the watches hand what they read: nowhere, as these tests only register.
struct Nowhere;

impl dsx_hal::power::PowerReports for Nowhere {
    fn update(&self, _state: PowerState) {}

    fn update_memory(&self, _low: bool) {}

    fn on_sleep_event(&self, _event: dsx_hal::power::SleepEvent) -> bool {
        true
    }

    fn on_memory_moment(&self, _hook: Box<dyn Fn() + Send + Sync>) {}
}

#[test]
fn fr10_the_service_can_follow_this_computers_sleep() {
    let watch =
        dsx_hal::power::host::watch_sleep(std::sync::Arc::new(Nowhere)).expect("the registration");
    drop(watch);
}

#[test]
fn nfr3_the_service_hears_this_computers_power_without_reading_it_again() {
    let watch = dsx_hal::power::host::watch_power(std::sync::Arc::new(Nowhere), None, "the guest")
        .expect("the registrations");
    drop(watch);
}
