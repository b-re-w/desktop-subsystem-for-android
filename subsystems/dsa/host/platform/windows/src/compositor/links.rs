//! Opening the web links apps in the user's Android open, in the user's default browser.
//!
//! The service cannot open anything in the user's session, so the window manager, which runs
//! there, watches the links over the local API and hands each to the shell with the `open`
//! verb, which starts the browser the user chose in Windows. Only http and https links it has
//! checked itself go to the shell: given a file path or another scheme, the shell would run a
//! program, and an app in Android must never be able to do that.

use std::sync::Arc;

use dsa_transport::Connector;

use crate::compositor::log::{note, CompositorLogger};

/// The build the window manager names itself by when it watches links.
const BUILD: &str = "dsa-wm links";

pub use dsa_host_core::links::{HostBrowser, LinkOpener};

/// Watches the links of the user's Android through `connector` and opens each with `opener`,
/// until `stop` is set.
pub fn follow(
    mut connector: Box<dyn Connector>,
    opener: &mut dyn LinkOpener,
    stop: dsa_transport::Stop,
    logger: Option<Arc<CompositorLogger>>,
) {
    let log = |message: &str| note(logger.as_deref(), message);
    dsa_host_core::links::follow(
        &mut *connector,
        &mut crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME),
        BUILD,
        opener,
        &stop,
        &log,
    );
}
