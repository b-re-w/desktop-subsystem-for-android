//! The computer's Bluetooth for the user's Android: the shared device layer's Windows Bluetooth
//! ([`dsx_hal::bluetooth::host`]), served to the service over the local API, with the pairing
//! question asked in the window manager's own dialog.
//!
//! The service runs as the machine and has none of the user's paired devices, pairing prompt
//! or privacy settings, so the window manager, which runs in the user's session, does what the
//! Android's Bluetooth HAL asks ([`dsa_host_core::bluetooth::server::serve`]).
//!
//! What stays here: [`serve`], which carries the requests over the local API, and the pairing
//! question, which is a dialog of the window manager's own in the user's language.

use std::sync::Arc;

use dsa_host_core::bluetooth::server::{self, Log, Make};
use dsa_host_core::bluetooth::HostBluetooth;
use dsa_host_core::ui_text::bluetooth_pairing::pairing_question_text;
use dsa_host_core::ui_text::fill;
use dsa_transport::Connector;

pub use dsx_hal::bluetooth::host::*;

use crate::compositor::log::{note, CompositorLogger};

/// What the window manager calls itself to the service.
const BUILD: &str = "dsa-wm bluetooth";

/// Serves the Bluetooth of the user's Android until `stop`.
pub fn serve(
    mut connector: Box<dyn Connector>,
    stop: dsa_transport::Stop,
    logger: Option<Arc<CompositorLogger>>,
) {
    // This thread stays in the multithreaded apartment while it serves, so the apartment, and
    // the Bluetooth objects made in it, outlast the short calls made on other threads.
    let _com = Apartment::enter();
    let log: Log = Arc::new(move |line: &str| note(logger.as_deref(), line));
    let make: Make = Arc::new(|| {
        WindowsBluetooth::open(dsa_host_core::IDENTITY.guest, Arc::new(ask_to_pair))
            .map(|host| Arc::new(host) as Arc<dyn HostBluetooth>)
    });
    server::serve(
        &mut *connector,
        &mut crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME),
        BUILD,
        make,
        &stop,
        log,
    );
}

/// Asks the user whether to pair with `device`, comparing `code` when the device shows one.
fn ask_to_pair(device: &str, code: Option<&str>) -> bool {
    use crate::compositor::fluent_dialog::{self, Answer, DialogText};
    let words = pairing_question_text(crate::ui_language::user_language());
    let body = match code {
        Some(code) => fill(words.compare, &[("code", code)]),
        None => words.consent.to_string(),
    };
    let text = DialogText {
        title: fill(words.heading, &[("device", device)]),
        body,
        check: None,
        primary: words.pair.to_string(),
        secondary: words.cancel.to_string(),
        keys: [None, None, None],
    };
    matches!(
        fluent_dialog::show(fluent_dialog::Request {
            text: &text,
            timeout: Some(PAIRING_ANSWER_WITHIN),
        }),
        Answer::Confirmed { .. }
    )
}

/// How long the pairing question waits for the user: a device stops waiting for a pairing
/// after about half a minute.
const PAIRING_ANSWER_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);
