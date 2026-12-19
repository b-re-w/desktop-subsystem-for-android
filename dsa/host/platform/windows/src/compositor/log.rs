//! The window programs' logs (the shared core's), with DSA's names for them, where DSA keeps
//! them, and how a DSA program reads the trace settings from the service.

use std::path::PathBuf;
use std::time::Duration;

pub use dsx_window::compositor::log::*;

use dsa_host_core::{input_trace as input_trace_line, resize_trace};

/// DSA's window programs in their logs: `dsa-wm` on standard error, and `DSA_INPUT_TRACE` and
/// `DSA_RESIZE_TRACE` for the traces.
pub static DSA_LOG_NAMES: LogNames = LogNames {
    program: "dsa-wm",
    input_trace_env: input_trace_line::DETAIL_ENV,
    resize_trace_env: resize_trace::DETAIL_ENV,
};

/// Returns the default log folder for the current user: `%LOCALAPPDATA%\DSA\logs`.
pub fn default_log_dir() -> PathBuf {
    crate::paths::UserRoot::current()
        .map(|root| root.logs())
        .unwrap_or_else(|| PathBuf::from("logs"))
}

/// Returns the default log file path: `%LOCALAPPDATA%\DSA\logs\dsa-wm.log`.
pub fn default_log_file() -> PathBuf {
    crate::paths::UserRoot::current()
        .map(|root| root.window_manager_log())
        .unwrap_or_else(|| PathBuf::from("logs").join("dsa-wm.log"))
}

/// Returns the app window host's log file path: `%LOCALAPPDATA%\DSA\logs\dsa-app-window.log`.
pub fn default_app_window_log_file() -> PathBuf {
    crate::paths::UserRoot::current()
        .map(|root| root.app_window_log())
        .unwrap_or_else(|| PathBuf::from("logs").join("dsa-app-window.log"))
}

/// Asks the service on the pipe `pipe_name` for the trace settings and takes them
/// ([`use_trace_settings`]). A service that cannot be asked leaves the traces off.
pub fn read_trace_settings(pipe_name: &str, build: &str) -> Result<(), String> {
    let mut connector = crate::pipe::NamedPipeConnector {
        name: pipe_name.to_string(),
    };
    let mut client = dsa_host_core::host_api::HostApiClient::connect(
        &mut connector,
        build,
        Duration::from_secs(5),
    )
    .map_err(|e| e.to_string())?;
    let report = client
        .settings(&dsa_host_core::android_api::SETTINGS_WIRE)
        .map_err(|e| e.to_string())?;
    use_trace_settings(report.settings.input_trace, report.settings.resize_trace);
    Ok(())
}
