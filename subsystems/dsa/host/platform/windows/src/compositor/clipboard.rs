//! The window manager's side of the shared clipboard.
//!
//! The service runs in session 0 and cannot reach the user's clipboard, so the window manager,
//! which runs in the user's session for as long as their Android runs, carries it. It listens
//! for changes to the user's clipboard ([`ClipboardWindow`]) and passes new text and images to
//! the service, and puts what the user's Android copies on the user's clipboard ([`sync`],
//! which runs the loop every host shares). The service decides whether anything crosses, from
//! the user's clipboard setting.
//!
//! The window, and how its formats become text and PNG, are the shared core's
//! (`dsx_hal::clipboard_window`). What the window manager put on the clipboard itself is not
//! passed back: the clipboard window ignores changes it made, and [`sync`] does not send the clip
//! it was just given.

use dsa_host_core::queue::Receiver;
use std::sync::Arc;

use dsa_host_core::clipboard::{self, Clip, HostClipboard};
use dsa_transport::Connector;
pub use dsx_hal::clipboard_window::ClipboardWindow;

use super::log::{note, CompositorLogger};

/// The build the window manager names itself by on the local API.
const BUILD: &str = "dsa-wm clipboard";

/// The class of the clipboard's window, and the name of its thread.
pub const WINDOW_CLASS: &str = "DsaWmClipboard";
pub const WINDOW_THREAD: &str = "dsa-wm-clipboard-window";

/// Keeps the user's clipboard and their Android's in step until `stop` is set; see
/// [`clipboard::sync`].
pub fn sync(
    connector: Box<dyn Connector>,
    clipboard: &mut dyn HostClipboard,
    changes: Receiver<Clip>,
    stop: dsa_transport::Stop,
    logger: Option<Arc<CompositorLogger>>,
) {
    clipboard::sync(
        connector,
        BUILD,
        clipboard,
        changes,
        &stop,
        &mut crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME),
        &|line| note(logger.as_deref(), line),
    );
}
