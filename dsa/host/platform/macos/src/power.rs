//! The Mac's power as the user's Android sees it: the shared device layer's
//! ([`dsx_hal::power::host`]), handing every reading to the agent's
//! [`dsa_host_core::power::PowerHub`].

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;

use dsa_host_core::power::PowerHub;

pub use dsx_hal::power::host::*;

/// Follows the Mac's power and sleep on a thread of its own and hands them to `hub` until
/// `stop` is set.
pub fn watch(hub: Arc<PowerHub>, stop: Arc<AtomicBool>) -> Result<thread::JoinHandle<()>, String> {
    dsx_hal::power::host::watch(hub, dsa_host_core::IDENTITY.guest, stop)
}
