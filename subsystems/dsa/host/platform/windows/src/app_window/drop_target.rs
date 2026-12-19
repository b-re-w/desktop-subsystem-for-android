//! Files dropped on a task window from Explorer (the shared core's drop target), and where DSA
//! sends them.
//!
//! A drop of files hands their paths to the window host's [`DropHandler`] on a thread of its
//! own, so the window never waits on a transfer: each file goes to the window's app
//! (`ACTION_SEND` to its package), and an APK goes to the install flow instead, as opening it
//! in Explorer would.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub use dsx_window::app_window::drop_target::*;

use dsa_host_core::files::{dropped, Dropped, FileAction, FileTransfer};
use dsa_host_core::host_api::HostApiClient;

use super::accessibility::ApiConnect;
use super::apk_install;
use super::launch::run_program;

/// The build the window host names itself by when it sends dropped files.
const BUILD: &str = "dsa-app-window drop";

/// The handler of a window host: each dropped file is shared with `package`, and an APK is
/// installed, on a thread of its own. `api` dials the service's local API; `note` logs.
pub fn handler(
    package: String,
    api: ApiConnect,
    note: Arc<dyn Fn(&str) + Send + Sync>,
) -> DropHandler {
    Arc::new(move |task_id, paths| {
        let (package, api, worker_note) = (package.clone(), Arc::clone(&api), Arc::clone(&note));
        let spawned = std::thread::Builder::new()
            .name("dsa-app-window-drop".into())
            .spawn(move || deliver(&package, &api, &*worker_note, task_id, &paths));
        if let Err(error) = spawned {
            note(&format!("dropped files cannot be sent: {error}"));
        }
    })
}

/// Sends each of `paths` where it goes, and logs what became of it.
fn deliver(package: &str, api: &ApiConnect, note: &dyn Fn(&str), task_id: i32, paths: &[PathBuf]) {
    for item in dropped(paths) {
        let outcome = match &item {
            Dropped::Install(path) => install(path),
            Dropped::Share(path) => share(package, api, path),
            Dropped::Skipped(path, why) => Err(format!("{}: {why}", path.display())),
        };
        match outcome {
            Ok(done) => note(&format!("task {task_id}: {done}")),
            Err(why) => {
                note(&format!(
                    "task {task_id}: a dropped file was not sent: {why}"
                ));
                super::launch::tell_user(
                    "Desktop Subsystem for Android",
                    &super::messages::drop_not_sent(&why),
                );
            }
        }
    }
}

/// Installs a dropped APK the way opening it in Explorer does: in the install window, which
/// shows what it is first, or else through this program's own install.
fn install(path: &std::path::Path) -> Result<String, String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let installed_program = crate::app_window::launch::window_manager_path(Some(program.as_path()))
        .and_then(|manager| manager.parent().map(|dir| dir.join("dsa-app-window.exe")))
        .unwrap_or(program);
    match apk_install::install_window(&installed_program) {
        Some(window) => run_program(&window, &apk_install::install_window_arguments(path)),
        None => run_program(
            &installed_program,
            &format!(
                "{} \"{}\"",
                apk_install::INSTALL_APK_ARGUMENT,
                path.display()
            ),
        ),
    }
    .map(|()| format!("installing {}", path.display()))
}

/// Shares a dropped file with the window's app.
fn share(package: &str, api: &ApiConnect, path: &std::path::Path) -> Result<String, String> {
    let mut file = FileTransfer::read(path, FileAction::Send)?;
    file.package = package.to_string();
    let mut connector = api();
    HostApiClient::connect(&mut *connector, BUILD, Duration::from_secs(5))
        .map_err(|e| format!("the DSA service cannot be reached: {e}"))?
        .open_file(&file)
        .map_err(|e| e.to_string())?;
    Ok(format!("shared {} with {package}", path.display()))
}
