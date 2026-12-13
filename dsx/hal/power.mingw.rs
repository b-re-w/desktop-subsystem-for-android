//! The computer's power and memory as Windows reports them.
//!
//! [`from_system_status`] reads the fields of Windows' `SYSTEM_POWER_STATUS`, [`read`] reads
//! them now, and [`decode_setting`] and [`PowerSettings`] read Windows' power setting
//! notifications (the power source, the battery's charge, battery or energy saver).
//! [`sleep_event`] reads its suspend and resume notifications. [`WindowsMemory`] waits on
//! Windows' memory notifications and on the subsystem's own moments, and reads the computer's
//! physical memory then.

use crate::power::{HostMemorySource, MemorySignal, MemoryWake, PowerState, SleepEvent};

/// `SYSTEM_POWER_STATUS.ACLineStatus`: on AC power.
const AC_ONLINE: u8 = 1;
/// A field Windows does not know.
const UNKNOWN: u8 = 255;
/// `SYSTEM_POWER_STATUS.BatteryFlag` bits.
const BATTERY_CHARGING: u8 = 8;
const NO_BATTERY: u8 = 128;
/// `SYSTEM_POWER_STATUS.SystemStatusFlag`: battery saver is on.
const SAVER_ON: u8 = 1;

/// The power state for the fields of a `SYSTEM_POWER_STATUS`. A computer without a battery,
/// or one whose battery Windows cannot read, is a full battery on AC power.
pub fn from_system_status(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
) -> PowerState {
    let power_saver = system_status_flag & SAVER_ON != 0;
    if battery_flag == UNKNOWN || battery_flag & NO_BATTERY != 0 {
        return PowerState {
            power_saver,
            ..PowerState::MAINS_ONLY
        };
    }
    let charging = battery_flag & BATTERY_CHARGING != 0;
    PowerState {
        // A charging battery means AC power even when Windows cannot say so directly.
        ac_online: ac_line_status == AC_ONLINE || (ac_line_status == UNKNOWN && charging),
        battery_present: true,
        // 255 when Windows does not know the charge.
        battery_percent: battery_life_percent.min(100),
        charging,
        power_saver,
    }
}

/// The computer's power now, or `None` when Windows cannot say.
pub fn read() -> Option<PowerState> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // SAFETY: a plain structure Windows fills in.
    let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: a valid pointer to that structure.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return None;
    }
    Some(from_system_status(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
        status.SystemStatusFlag,
    ))
}

/// The time limit of [`WindowsMemory`]'s wait: none. Windows has no notification for the
/// available share of memory crossing a line of the caller's choosing, so the memory is read
/// when Windows' own low and high memory resource notifications are set, and at each moment
/// the subsystem changes how much memory it uses; never on a timer.
pub const MEMORY_WAIT_TIMEOUT: u32 = windows_sys::Win32::System::Threading::INFINITE;

/// Windows' memory resource notifications (`CreateMemoryResourceNotification`, low and high),
/// and an event that wakes the wait for the subsystem's own moments and for the end. Waited on
/// by the subsystem's memory follow on its power thread.
pub struct WindowsMemory {
    /// Set while Windows says physical memory is low; `None` when Windows would not make it.
    low: Option<windows_sys::Win32::Foundation::HANDLE>,
    /// Set while Windows says physical memory is plentiful; `None` when Windows would not make
    /// it.
    high: Option<windows_sys::Win32::Foundation::HANDLE>,
    /// An auto-reset event set for a moment and for the end.
    wake: windows_sys::Win32::Foundation::HANDLE,
    moment: std::sync::atomic::AtomicBool,
    stop: std::sync::atomic::AtomicBool,
    /// What the guest is called, in the log.
    guest: &'static str,
}

// SAFETY: the handles are kernel objects any thread may wait on, set or close; the flags are
// atomics.
unsafe impl Send for WindowsMemory {}
unsafe impl Sync for WindowsMemory {}

impl WindowsMemory {
    /// Makes the notifications and the event. Without the event nothing can wake the wait, so
    /// that alone is an error; without a notification the wait goes on for the subsystem's
    /// moments and the reason is logged, naming `guest`, what the guest is called.
    pub fn new(guest: &'static str) -> Result<WindowsMemory, String> {
        use windows_sys::Win32::System::Memory::{
            CreateMemoryResourceNotification, HighMemoryResourceNotification,
            LowMemoryResourceNotification,
        };
        use windows_sys::Win32::System::Threading::CreateEventW;
        // SAFETY: an unnamed auto-reset event, not set, with default security.
        let wake = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if wake.is_null() {
            return Err(format!(
                "making the event that wakes the memory wait: {}",
                std::io::Error::last_os_error()
            ));
        }
        let notification = |kind, what: &str| {
            // SAFETY: a plain call that returns a handle or null.
            let handle = unsafe { CreateMemoryResourceNotification(kind) };
            if handle.is_null() {
                eprintln!(
                    "power: Windows' {what} memory notification is not there, so the computer's \
                     memory is read only when {guest}'s use of it changes: {}",
                    std::io::Error::last_os_error()
                );
                None
            } else {
                Some(handle)
            }
        };
        Ok(WindowsMemory {
            low: notification(LowMemoryResourceNotification, "low"),
            high: notification(HighMemoryResourceNotification, "high"),
            wake,
            moment: std::sync::atomic::AtomicBool::new(false),
            stop: std::sync::atomic::AtomicBool::new(false),
            guest,
        })
    }

    /// Wakes the wait for a moment the subsystem changed how much memory it uses: the memory is read
    /// then. Does not wait for the reading.
    pub fn moment(&self) {
        self.moment.store(true, std::sync::atomic::Ordering::SeqCst);
        // SAFETY: the event lives as long as self.
        unsafe { windows_sys::Win32::System::Threading::SetEvent(self.wake) };
    }

    /// Ends the wait, now and for good.
    pub fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // SAFETY: the event lives as long as self.
        unsafe { windows_sys::Win32::System::Threading::SetEvent(self.wake) };
    }
}

impl HostMemorySource for WindowsMemory {
    fn wait(&self, watching: MemorySignal) -> Option<MemoryWake> {
        use std::sync::atomic::Ordering;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForMultipleObjects;
        let signal = match watching {
            MemorySignal::Low => self.low,
            MemorySignal::High => self.high,
        };
        loop {
            // A flag is set before its event, so one set while the thread was awake is seen
            // here, and the event left set only ends the next wait early.
            if self.stop.load(Ordering::SeqCst) {
                return None;
            }
            if self.moment.swap(false, Ordering::SeqCst) {
                return Some(MemoryWake::Moment);
            }
            // Without the notification only the event is waited on.
            let handles = [self.wake, signal.unwrap_or(self.wake)];
            let count = if signal.is_some() { 2 } else { 1 };
            // SAFETY: valid handles that live as long as self.
            let woke =
                unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, MEMORY_WAIT_TIMEOUT) };
            match woke.wrapping_sub(WAIT_OBJECT_0) {
                // The event: the flags say why, at the top of the loop.
                0 => continue,
                1 => return Some(MemoryWake::Signaled(watching)),
                _ => {
                    // Waiting again would fail again, at once and for ever.
                    eprintln!(
                        "power: the wait for the computer's memory failed, so {} hears no \
                         more of it: {}",
                        self.guest,
                        std::io::Error::last_os_error()
                    );
                    return None;
                }
            }
        }
    }

    fn read(&self) -> Option<(u64, u64)> {
        dsx_memory::host_facts::host::read_memory()
    }
}

impl Drop for WindowsMemory {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        // SAFETY: handles made in new and closed only here.
        unsafe {
            for handle in [self.low, self.high].into_iter().flatten() {
                CloseHandle(handle);
            }
            CloseHandle(self.wake);
        }
    }
}

/// `GUID_ACDC_POWER_SOURCE`: a `SYSTEM_POWER_CONDITION` (0 AC, 1 battery, 2 a short-term
/// source such as a UPS).
pub const GUID_ACDC_POWER_SOURCE: u128 = 0x5d3e9a59_e9d5_4b00_a6bd_ff34ff516548;
/// `GUID_BATTERY_PERCENTAGE_REMAINING`: the charge, from 0 to 100.
pub const GUID_BATTERY_PERCENTAGE_REMAINING: u128 = 0xa7ad8041_b45a_4cae_87a3_eecbb468a9e1;
/// `GUID_POWER_SAVING_STATUS`: battery saver off (0) or on (1). Windows 11 24H2 keeps it for
/// older programs and reports energy saver through [`GUID_ENERGY_SAVER_STATUS`].
pub const GUID_POWER_SAVING_STATUS: u128 = 0xe00958c0_c213_4ace_ac77_fecced2eeea5;
/// `GUID_ENERGY_SAVER_STATUS` (Windows 11 24H2 and later): an `ENERGY_SAVER_STATUS`, off (0),
/// standard (1) or high savings (2). Its value is the one the Windows SDK's `winnt.h` (from
/// 10.0.26100) defines; `windows-sys` does not have it yet.
pub const GUID_ENERGY_SAVER_STATUS: u128 = 0x550e8400_e29b_41d4_a716_446655440000;

/// `ENERGY_SAVER_OFF`.
const ENERGY_SAVER_OFF: u32 = 0;
/// `PBT_POWERSETTINGCHANGE`: the type of a power setting notification.
pub const PBT_POWERSETTINGCHANGE: u32 = 0x8013;

/// What one power setting notification says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSetting {
    /// The power source: AC (true) or not.
    AcPower(bool),
    /// The battery's charge, from 0 to 100.
    BatteryPercent(u8),
    /// Battery saver, as Windows before 11 24H2 reports it.
    BatterySaver(bool),
    /// Energy saver's level, as Windows 11 24H2 and later report it; 0 is off.
    EnergySaver(u32),
}

/// Reads a `POWERBROADCAST_SETTING` (the setting's GUID, the data's length, the data), as
/// Windows hands it to a power setting notification. `None` for a setting this does not follow
/// or data too short for it.
pub fn decode_setting(broadcast: &[u8]) -> Option<PowerSetting> {
    let guid = broadcast.get(..16)?;
    let length = u32::from_le_bytes(broadcast.get(16..20)?.try_into().ok()?) as usize;
    let data = broadcast.get(20..20usize.checked_add(length)?)?;
    let value = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    // A GUID in memory: Data1, Data2 and Data3 little-endian, Data4 as it is.
    let data1 = u32::from_le_bytes(guid[0..4].try_into().ok()?);
    let data2 = u16::from_le_bytes(guid[4..6].try_into().ok()?);
    let data3 = u16::from_le_bytes(guid[6..8].try_into().ok()?);
    let data4 = u64::from_be_bytes(guid[8..16].try_into().ok()?);
    let guid = (u128::from(data1) << 96)
        | (u128::from(data2) << 80)
        | (u128::from(data3) << 64)
        | u128::from(data4);
    match guid {
        GUID_ACDC_POWER_SOURCE => Some(PowerSetting::AcPower(value == 0)),
        GUID_BATTERY_PERCENTAGE_REMAINING => {
            Some(PowerSetting::BatteryPercent(value.min(100) as u8))
        }
        GUID_POWER_SAVING_STATUS => Some(PowerSetting::BatterySaver(value != 0)),
        GUID_ENERGY_SAVER_STATUS => Some(PowerSetting::EnergySaver(value)),
        _ => None,
    }
}

/// What the power setting notifications have said so far, laid over what
/// `GetSystemPowerStatus` reads. Its battery saver flag does not follow Windows 11 24H2's
/// energy saver, so the saver comes from the notifications: energy saver once Windows has
/// reported it, battery saver before that, and the read flag until either has come.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PowerSettings {
    battery_saver: Option<bool>,
    energy_saver: Option<u32>,
}

impl PowerSettings {
    /// Takes in one notification. The power source and the charge are read again with the
    /// rest, so only the saver is kept.
    pub fn take(&mut self, setting: PowerSetting) {
        match setting {
            PowerSetting::AcPower(_) | PowerSetting::BatteryPercent(_) => {}
            PowerSetting::BatterySaver(on) => self.battery_saver = Some(on),
            PowerSetting::EnergySaver(level) => self.energy_saver = Some(level),
        }
    }

    /// Whether the host saves energy: any energy saver level but off, or battery saver.
    pub fn power_saver(&self, read: bool) -> bool {
        match (self.energy_saver, self.battery_saver) {
            (Some(level), _) => level != ENERGY_SAVER_OFF,
            (None, Some(on)) => on,
            (None, None) => read,
        }
    }

    /// The power state: `read` (from `GetSystemPowerStatus`, which alone says whether a
    /// battery is there and charging) with the saver the notifications said.
    pub fn apply(&self, read: PowerState) -> PowerState {
        PowerState {
            power_saver: self.power_saver(read.power_saver),
            ..read
        }
    }
}

/// `PBT_APMSUSPEND`.
const PBT_APMSUSPEND: u32 = 0x4;
/// `PBT_APMRESUMESUSPEND`: woke, and a person is there.
const PBT_APMRESUMESUSPEND: u32 = 0x7;
/// `PBT_APMRESUMEAUTOMATIC`: woke, whatever woke it. Always sent on waking.
const PBT_APMRESUMEAUTOMATIC: u32 = 0x12;

/// The event a power broadcast type of a suspend and resume notification stands for, or
/// `None` for one that says neither.
pub fn sleep_event(broadcast_type: u32) -> Option<SleepEvent> {
    match broadcast_type {
        PBT_APMSUSPEND => Some(SleepEvent::Sleeping),
        PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => Some(SleepEvent::Woke),
        _ => None,
    }
}
