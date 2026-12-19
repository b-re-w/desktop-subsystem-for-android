//! The window host's Dock menu: the shared core's ([`dsx_window::compositor::dock_menu`]), with
//! DSA's shortcuts.

use std::path::{Path, PathBuf};

use dsa_host_core::host_api::HostApiClient;
use dsa_host_unix::socket::UnixLocalConnector;
pub use dsx_window::compositor::dock_menu::*;

use super::window_host::BUILD;
use crate::shell::app_stubs::shortcuts_in;

/// How long the request to start a shortcut may take.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// DSA's shortcuts of `package`: the ones the window manager last wrote into the app's bundle
/// ([`crate::shell::app_stubs::SHORTCUTS_KEY`] in its `Info.plist`), started in Android through
/// the service at `host_api`.
pub struct ServiceShortcuts {
    pub package: String,
    pub host_api: PathBuf,
}

impl DockShortcuts for ServiceShortcuts {
    fn listed(&self, bundle: &Path) -> Vec<DockShortcut> {
        std::fs::read_to_string(bundle.join("Contents/Info.plist"))
            .map(|plist| {
                shortcuts_in(&plist)
                    .into_iter()
                    .map(|shortcut| DockShortcut {
                        id: shortcut.id,
                        label: shortcut.label,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn start(&self, id: &str) -> Result<(), String> {
        let mut connector = UnixLocalConnector {
            path: self.host_api.clone(),
        };
        HostApiClient::connect(&mut connector, BUILD, TIMEOUT)
            .and_then(|mut client| client.launch_shortcut(&self.package, id))
            .map_err(|e| format!("{e} (of {})", self.package))
    }
}
