//! The host computer's power, as the guests see it: AC or battery, the charge, battery saver,
//! the host's sleep and wake, and the host running short of memory.
//!
//! A guest has no battery of its own. The host reads its own power through the platform and
//! hands each reading to the subsystem's [`PowerReports`], which passes it on to every running
//! guest: there it is the device's battery, its battery saver, its sleep and its memory
//! pressure.
//!
//! Nothing here names a host operating system API. Each host reads its power in its own
//! adapter (`host`).

// Each host's power: how it reads its battery, its sleep and its memory pressure, and hears
// them change.
#[cfg(target_os = "macos")]
#[path = "power.macos.rs"]
pub mod host;

use dsx_protocol::control;

/// The host's power at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerState {
    /// Whether the host runs on AC power; false while it runs on its battery.
    pub ac_online: bool,
    /// Whether the host has a battery.
    pub battery_present: bool,
    /// The battery's charge, from 0 to 100.
    pub battery_percent: u8,
    /// Whether the battery is charging.
    pub charging: bool,
    /// Whether the host's battery saver is on.
    pub power_saver: bool,
}

impl PowerState {
    /// A host without a battery: a full battery on AC power, as the guest is told.
    pub const MAINS_ONLY: PowerState = PowerState {
        ac_online: true,
        battery_present: false,
        battery_percent: 100,
        charging: false,
        power_saver: false,
    };

    /// The control message that carries this state.
    pub fn to_control(&self) -> control::PowerState {
        control::PowerState {
            ac_online: self.ac_online,
            battery_present: self.battery_present,
            battery_percent: u32::from(self.battery_percent.min(100)),
            charging: self.charging,
            power_saver: self.power_saver,
        }
    }
}

/// What the host's platform says about its sleep, from its suspend and resume notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepEvent {
    /// The host is about to sleep, hibernate or enter modern standby's sleep.
    Sleeping,
    /// The host woke.
    Woke,
}

/// Where a host's adapter hands what it reads of the host's power: the subsystem's hub, which
/// passes it on to every running guest.
pub trait PowerReports: Send + Sync {
    /// The host's power now. Only a change goes further.
    fn update(&self, state: PowerState);
    /// Whether the host is short of memory now. Only a change goes further.
    fn update_memory(&self, low: bool);
    /// The host is about to sleep, or woke. Before a sleep, returns once every guest has put its
    /// data on disk or the subsystem stopped waiting; true when every guest answered (always on
    /// waking).
    fn on_sleep_event(&self, event: SleepEvent) -> bool;
}
