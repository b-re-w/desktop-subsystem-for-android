//! The host computer's power, as the guests see it.
//!
//! A guest has no battery of its own. The host reads its own power (AC or battery, the
//! charge, battery saver) through the platform and hands it to every running Android. There the
//! health HAL reports it as the device's battery and the agent follows its battery saver, so
//! apps and Doze behave as they would on a device running on that power.
//!
//! The host's sleep travels the same way: before the host sleeps every running Android is
//! told and puts its data on disk, and when it wakes each one has its clock set and returns
//! to the state it had ([`PowerHub::host_sleeping`], [`PowerHub::host_woke`]). When the host's
//! clock is set while it is awake, each one has its clock set and nothing else changes
//! ([`PowerHub::host_clock_changed`]).
//!
//! The host's memory travels the same way: when the host runs short of memory, every running
//! Android is told, and gives back what it can spare, cached app processes first (see
//! [`MemoryPressure`]).
//!
//! Nothing reads the host's memory on a timer. It is read when the platform's own low and high
//! memory signals change ([`MemorySignal`]), and at each moment DSA itself changes how much
//! memory it uses ([`MemoryMoment`]): sessions and the hub name those moments, and the
//! platform, which alone can read the memory, is asked for a reading then
//! ([`PowerHub::on_memory_moment`], [`follow_memory`]).
//!
//! The hub and its rules are the shared device layer's ([`dsx_hal::power`]). What is DSA's is
//! the session the hub follows: each running Android's [`Session`] takes what the hub hands it
//! ([`PowerFollower`]) and tells its guest in Android's own messages.

use std::sync::mpsc;
use std::time::SystemTime;

use crate::session::Session;
use dsx_process::session::SessionState;

pub use dsx_hal::power::{
    follow_memory, HostMemorySource, MemoryFollow, MemoryMoment, MemoryMomentHook, MemoryPressure,
    MemoryReads, MemorySignal, MemoryWake, PowerFollower, PowerHub, PowerReports, PowerState,
    SleepEvent, CLEAR_PERCENT, LOW_PERCENT, OTHER_WAKE_READ_GAP, SLEEP_WAIT,
};

/// The hub hands each running Android's session the host's power, its memory pressure, its
/// sleep and its waking, and where its memory moments go.
impl PowerFollower for Session {
    fn set_power(&self, state: PowerState) {
        Session::set_power(self, state);
    }

    fn host_memory_low(&self, low: bool) {
        Session::host_memory_low(self, low);
    }

    fn host_sleeping(&self) -> mpsc::Receiver<()> {
        Session::host_sleeping(self)
    }

    fn host_woke(&self, wall_clock: SystemTime) {
        Session::host_woke(self, wall_clock);
    }

    fn host_clock_set(&self, wall_clock: SystemTime) {
        Session::host_clock_set(self, wall_clock);
    }

    fn on_memory_moment(&self, hook: MemoryMomentHook) {
        Session::on_memory_moment(self, hook);
    }
}

/// The memory moment a session's change from `from` to `to` is, if it is one: the session's
/// states are the process layer's, and the moments the device layer's, which does not depend on
/// it.
pub fn memory_moment_of_change(from: SessionState, to: SessionState) -> Option<MemoryMoment> {
    if from == to {
        return None;
    }
    match (from, to) {
        (_, SessionState::Dozing) => Some(MemoryMoment::DozeEntered),
        (SessionState::Dozing, _) => Some(MemoryMoment::DozeLeft),
        (_, SessionState::Starting) => Some(MemoryMoment::VmStarted),
        (_, SessionState::Stopped) => Some(MemoryMoment::VmStopped),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr2_doze_and_the_vms_start_and_stop_are_memory_moments() {
        use SessionState::*;
        let moment = memory_moment_of_change;
        assert_eq!(moment(Active, Dozing), Some(MemoryMoment::DozeEntered));
        assert_eq!(moment(Dozing, Active), Some(MemoryMoment::DozeLeft));
        assert_eq!(moment(Dozing, Frozen), Some(MemoryMoment::DozeLeft));
        assert_eq!(moment(Stopped, Starting), Some(MemoryMoment::VmStarted));
        assert_eq!(moment(Stopping, Stopped), Some(MemoryMoment::VmStopped));
        assert_eq!(moment(Starting, Active), None);
        assert_eq!(moment(Active, Active), None);
    }
}
