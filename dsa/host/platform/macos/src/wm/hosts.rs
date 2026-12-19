//! The window manager's end of the app window hosts' connections: the shared window manager's
//! ([`dsx_window::wm::hosts`]), on `dsa-wm`'s socket (`window-manager.sock` in the user's DSA
//! folder, mode 0600), and the build it names itself by.

use std::path::Path;
use std::time::Duration;

use dsa_host_core::host_api::HostApiClient;
use dsa_host_unix::socket::{UnixLocalConnector, UnixLocalListener};

pub use dsx_window::wm::hosts::{listen, HostLink, Wake};

/// The build the window manager names itself by to the window hosts.
pub const BUILD: &str = concat!("dsa-wm ", env!("CARGO_PKG_VERSION"));

/// How long one call to the service may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// A client of the service's local API at `host_api`, named by [`BUILD`].
pub fn connect(host_api: &Path) -> Result<HostApiClient, String> {
    let mut connector = UnixLocalConnector {
        path: host_api.to_path_buf(),
    };
    HostApiClient::connect(&mut connector, BUILD, CALL_TIMEOUT).map_err(|e| e.to_string())
}

/// The window manager's socket at `socket` (mode 0600), its folder made first. An error when
/// it cannot be made.
pub fn bind(socket: &Path) -> Result<UnixLocalListener, String> {
    if let Some(folder) = socket.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("creating {}: {e}", folder.display()))?;
    }
    UnixLocalListener::bind(socket, 0o600)
        .map_err(|e| format!("listening on {}: {e}", socket.display()))
}
