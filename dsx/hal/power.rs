//! The host computer's power and memory, as each host reads them for the guests.
//!
//! A guest has no battery of its own: the host reads its power ([`PowerState`]) and hands it to
//! the guest. The host's sleep ([`SleepEvent`]) and its memory ([`HostMemorySource`]) travel
//! the same way. What the subsystem does with them is its own; this holds what every host
//! reads.
//!
//! Nothing here names a host operating system API.

// Each host's power, sleep and memory signals, as Windows reports them.
#[cfg(windows)]
#[path = "power.mingw.rs"]
pub mod host;

use std::time::Duration;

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

/// The platform's own signals about the host's memory, which it waits on. Each is set while
/// its condition holds, and the two never hold at once: there is a gap between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemorySignal {
    /// The host's memory is low, by the platform's own measure.
    Low,
    /// The host's memory is plentiful again, by the platform's own measure.
    High,
}

/// Why the platform's memory wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryWake {
    /// The signal it waited on is set.
    Signaled(MemorySignal),
    /// The subsystem changed how much memory it uses: one of its memory moments.
    Moment,
    /// Something else woke a thread that may read the memory while it is awake anyway, such as
    /// a power notification.
    Other,
}

/// Where the host's memory comes from: the platform's reading, and its wait for the next
/// reason to read it.
pub trait HostMemorySource {
    /// Waits, with no time limit, until `watching` is set, a memory moment or another wake
    /// comes; `None` once the follow is to end.
    fn wait(&self, watching: MemorySignal) -> Option<MemoryWake>;
    /// The host's physical memory, total and available, in KiB, or `None` when the platform
    /// cannot say.
    fn read(&self) -> Option<(u64, u64)>;
}

/// What the host's platform says about its sleep, from its suspend and resume notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepEvent {
    /// The host is about to sleep, hibernate or enter modern standby's sleep.
    Sleeping,
    /// The host woke.
    Woke,
}

/// How long the host's sleep waits for the guests to put their data on disk. A host's suspend
/// notification gives its programs only a short time, and a sleep that a person asked for
/// must not wait on a guest that does not answer.
pub const SLEEP_WAIT: Duration = Duration::from_secs(2);
