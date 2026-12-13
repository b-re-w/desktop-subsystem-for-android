//! Game controllers through the GameController framework: the shared device layer's
//! ([`dsx_hal::gamepads::host`]), telling the carrier of the user's Android, with work handed
//! to this program's main thread.

use std::sync::Arc;

use dsa_host_core::gamepads::PadSignals;

pub use dsx_hal::gamepads::host::*;

/// Hears the controllers the Mac has now and those that come and go, telling `signals` of
/// every change.
pub fn start(signals: PadSignals) {
    dsx_hal::gamepads::host::start(
        Arc::new(move |pads| signals.pads(pads)),
        crate::objc::ON_MAIN,
    );
}

/// The motors of the Mac's controllers, run from any thread.
pub fn motors() -> Motors {
    Motors::new(crate::objc::ON_MAIN)
}
