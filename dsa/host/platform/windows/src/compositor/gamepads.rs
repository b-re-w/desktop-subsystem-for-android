//! The user's game controllers for their Android: the shared device layer's Windows controllers
//! ([`dsx_hal::gamepads::host`]), carried to the service over the local API.
//!
//! The service runs in session 0, where no controller is read, so the window manager, which
//! runs in the user's session, reads them and gives them to the service
//! ([`dsa_host_core::gamepads::follow_events`]). The buttons, sticks and triggers reach Android
//! only while one of its windows is in front (or the last one shows an app that keeps its
//! focus), which the window hosts say ([`super::hosts::follow_controllers_reach`]), and each
//! change goes to the window with the keyboard focus too, for its key map.
//!
//! What stays here is what needs the local API and the windows: [`follow`].

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsa_host_core::gamepads;
use dsa_transport::{Connection, Connector, TransportError};

pub use dsx_hal::gamepads::host::*;

use super::log::{note, CompositorLogger};

/// The build the window manager names itself by when it carries the controllers.
const BUILD: &str = "dsa-wm gamepads";

/// The window manager's one connector to the service, for each connection the carrier makes.
struct SharedConnector(Arc<Mutex<Box<dyn Connector>>>);

impl Connector for SharedConnector {
    fn connect(&mut self, timeout: Duration) -> Result<Box<dyn Connection>, TransportError> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connect(timeout)
    }
}

/// Carries the user's controllers to their Android until `stop` is set.
///
/// This thread reads them when Windows says something of them ([`read`]), and a thread of the
/// carrier's own carries what it read to the service and runs the motors, waiting on what this
/// one signals, on the service and on whether the controllers reach Android
/// ([`super::hosts::follow_controllers_reach`]).
pub fn follow(
    connector: Box<dyn Connector>,
    stop: dsa_transport::Stop,
    logger: Option<Arc<CompositorLogger>>,
) {
    let (signals, waits) = gamepads::pad_signals();
    // Each change goes to the window with the keyboard focus too, for its key map.
    let signals = signals.with_listener(Arc::new(|pads: &[_]| super::hosts::pads_changed(pads)));
    let (ear, heard) = gamepads::pad_ear();
    // The Games page opening reads the batteries again.
    let waits = waits.tell_looks(ear.clone());
    super::hosts::follow_controllers_reach(Some(Box::new({
        let signals = signals.clone();
        move |reach| signals.active(reach)
    })));
    let carrier = {
        let (stop, logger) = (stop.clone(), logger.clone());
        let connector = Arc::new(Mutex::new(connector));
        std::thread::Builder::new()
            .name("dsa-wm-gamepads-carry".into())
            .spawn(move || {
                let mut connect = move || -> Box<dyn Connector> {
                    Box::new(SharedConnector(Arc::clone(&connector)))
                };
                let log = |line: &str| note(logger.as_deref(), line);
                gamepads::follow_events(
                    &mut connect,
                    &mut crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME),
                    BUILD,
                    waits,
                    &stop,
                    &mut xinput_rumble,
                    &log,
                );
            })
    };
    let carrier = match carrier {
        Ok(carrier) => carrier,
        Err(why) => {
            note(
                logger.as_deref(),
                &format!("gamepads: the controllers cannot be carried: {why}"),
            );
            super::hosts::follow_controllers_reach(None);
            return;
        }
    };
    read(ear, heard, &signals, &stop, &|line: &str| {
        note(logger.as_deref(), line)
    });
    super::hosts::follow_controllers_reach(None);
    let _ = carrier.join();
}
