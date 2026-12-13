//! The game controllers under `/dev/input`, read by the shared device layer's Linux reader
//! (`dsx_hal::gamepads::host`), which tells the core's carrier of every change through the
//! compositor's [`PadSignals`].

use std::os::fd::RawFd;
use std::sync::Arc;

use dsa_host_core::gamepads::PadSignals;

pub use dsx_hal::gamepads::host::Motors;

/// The user's controllers: the inotify watch on `/dev/input` that the compositor's loop waits
/// on, and the reader while a controller is attached.
pub struct Gamepads(dsx_hal::gamepads::host::Gamepads);

impl Gamepads {
    /// Watches `/dev/input` and takes the controllers attached now, telling `signals` of them.
    pub fn start(signals: PadSignals) -> Result<Gamepads, String> {
        dsx_hal::gamepads::host::Gamepads::start(Arc::new(move |pads| signals.pads(pads)))
            .map(Gamepads)
    }

    /// The descriptor the compositor's loop waits on; when it is readable, call
    /// [`Gamepads::hotplug`].
    pub fn fd(&self) -> RawFd {
        self.0.fd()
    }

    /// Runs the controllers' motors.
    pub fn motors(&self) -> Motors {
        self.0.motors()
    }

    /// Takes what inotify says came to `/dev/input`.
    pub fn hotplug(&self) {
        self.0.hotplug();
    }
}
