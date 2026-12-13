//! The host's location for the user's Android, from the Windows location service.
//!
//! The service runs as the machine and cannot see the user's location privacy settings, so
//! the window manager, which runs in the user's session, gives Android the location. Windows
//! applies the user's settings to it as to any desktop app, and shows that location is in use
//! while it runs. It runs the Windows location service ([`WindowsGeolocator`]) only while the
//! user's Android wants a location ([`dsa_host_core::location::follow`]), and stops it as soon
//! as Android wants none.

use std::sync::Arc;

use dsa_host_core::location;
use dsa_transport::Connector;
use dsx_hal::location::host::WindowsGeolocator;

use crate::compositor::log::{note, CompositorLogger};

/// The build the window manager names itself by when it gives the location.
const BUILD: &str = "dsa-wm location";

/// Gives the user's Android the computer's location until `stop` is set.
pub fn follow(
    mut connector: Box<dyn Connector>,
    stop: dsa_transport::Stop,
    logger: Option<Arc<CompositorLogger>>,
) {
    // The Windows location service is a WinRT object, used from this thread and its events.
    let _com = MultithreadedApartment::enter();
    let mut provider = WindowsGeolocator::new(dsa_host_core::IDENTITY.short);
    let log = |line: &str| note(logger.as_deref(), line);
    location::follow(
        &mut *connector,
        &mut crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME),
        BUILD,
        &mut provider,
        &stop,
        &log,
    );
}

/// COM for this thread, in the multithreaded apartment, so waiting for an answer from the
/// location service blocks nothing it needs.
struct MultithreadedApartment {
    initialised: bool,
}

impl MultithreadedApartment {
    fn enter() -> MultithreadedApartment {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        // SAFETY: initialises COM for this thread; undone on drop when it succeeded.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        MultithreadedApartment {
            initialised: result.is_ok(),
        }
    }
}

impl Drop for MultithreadedApartment {
    fn drop(&mut self) {
        if self.initialised {
            // SAFETY: balances the successful CoInitializeEx of this thread.
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}
