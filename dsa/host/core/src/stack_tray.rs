//! DSA's own icon in the notification area (the shared core's rules), with DSA's name in its
//! tooltip, the time [Stop all] waits for Android, and the user's setting to start Android at
//! sign-in read and written through DSA's local API.

use std::time::Duration;

use crate::session::SessionState;
use crate::ui_text::stack_tray::{StackTrayWords, PRODUCT};

pub use dsx_window::stack_tray::*;

/// How long [Stop all] waits for Android to be reported stopped: the time the service gives
/// Android to shut down before it turns it off ([`crate::session::DEFAULT_STOP_TIMEOUT`]).
pub const STOP_WAIT: Duration = crate::session::DEFAULT_STOP_TIMEOUT;

/// [Stop all]'s wait for Android to be reported stopped, for [`STOP_WAIT`].
pub trait StopWait {
    /// [`StatusBoard::wait_until_guest_stopped`] for Android and [`STOP_WAIT`].
    fn wait_until_stopped(&self) -> Result<(), String>;
}

impl StopWait for StatusBoard {
    fn wait_until_stopped(&self) -> Result<(), String> {
        self.wait_until_guest_stopped(crate::IDENTITY.guest, STOP_WAIT)
    }
}

/// The icon's tooltip: DSA's name, and the state Android is in now.
pub fn tooltip(state: Option<SessionState>, words: &StackTrayWords) -> String {
    tooltip_of(PRODUCT, state, words)
}

/// The user's setting to start Android at sign-in, read through `client`. Every host's
/// [`Stack::start_at_sign_in`] reads it this way.
pub fn read_start_at_sign_in(client: &mut crate::host_api::HostApiClient) -> Result<bool, String> {
    client
        .settings_wire()
        .map(|settings| settings.start_at_sign_in)
        .map_err(|e| e.to_string())
}

/// Keeps `on` as the user's setting to start Android at sign-in through `client`, leaving every
/// other setting as the service has it, the guest's own as `guest` reads and writes them. Every
/// host's [`Stack::set_start_at_sign_in`] writes it this way.
pub fn write_start_at_sign_in(
    client: &mut crate::host_api::HostApiClient,
    guest: &dyn crate::host_api::GuestSettingsWire,
    on: bool,
) -> Result<bool, String> {
    let mut settings = client.settings(guest).map_err(|e| e.to_string())?.settings;
    settings.start_at_sign_in = on;
    client
        .set_settings(&settings, guest)
        .map(|report| report.settings.start_at_sign_in)
        .map_err(|e| e.to_string())
}
