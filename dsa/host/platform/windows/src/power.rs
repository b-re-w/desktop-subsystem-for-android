//! The computer's power as Windows reports it, for the guests' battery state.
//!
//! The shared device layer reads and follows it ([`dsx_hal::power::host`]): the power status,
//! the power setting and suspend notifications, and the memory notifications. Each reading
//! goes to the service's [`PowerHub`], which tells every running Android. What stays here
//! names the guest for the shared layer's log.
//!
//! [`PowerHub`]: dsa_host_core::power::PowerHub

#[cfg(windows)]
pub use dsx_hal::power::host::*;

// What this computer says about itself, which the shared core keeps beside the HostFacts port.
#[cfg(windows)]
pub use dsx_memory::host_facts::host::{read_installed_memory_kb, read_memory, ComputerFacts};

/// Follows the computer's power and memory until `stop` is used, handing both to `hub`
/// ([`dsx_hal::power::host::follow`]), with Android named in the log.
#[cfg(windows)]
pub fn follow(hub: std::sync::Arc<dsa_host_core::power::PowerHub>, stop: dsa_transport::Stop) {
    dsx_hal::power::host::follow(hub, dsa_host_core::IDENTITY.guest, stop);
}

/// Starts handing Windows' suspend and resume notifications to `hub`, until the watch is
/// dropped ([`dsx_hal::power::host::watch_sleep`]).
#[cfg(windows)]
pub fn watch_sleep(
    hub: std::sync::Arc<dsa_host_core::power::PowerHub>,
) -> Result<SleepWatch, String> {
    dsx_hal::power::host::watch_sleep(hub)
}

/// The hosts' shared sleep events.
pub use dsa_host_core::power::{SleepEvent, SLEEP_WAIT};

/// Hands `event` to `hub`: before the computer sleeps every Android writes its data, waited
/// for at most [`SLEEP_WAIT`]; when it wakes every Android has its clock set.
pub fn on_sleep_event(hub: &dsa_host_core::power::PowerHub, event: SleepEvent) {
    hub.on_sleep_event(event);
}

// The clock that stands still while the computer sleeps, which the shared core keeps with `awake`.
#[cfg(windows)]
pub use dsx_process::awake::host::awake_time;
