//! The window manager on macOS, `dsa-wm`: the user's compositor.
//!
//! It runs as the user, started by its launchd agent (or by `dsa-hostd`), and owns no app's
//! window: only the panels of the widgets placed on the desktop, which its main thread runs as
//! an accessory app (no Dock icon). It starts the graphics renderer (`dsa-gfx`, gfxstream on MoltenVK, in a process of its own:
//! see `crate::gfx`), which serves the guest's graphics streams, and starts it again whenever
//! it ends. It follows the guest's tasks through the service's local API, starts one window host
//! (`dsa-app-window`, in the app's own bundle) per app, and hands each task's frames to its
//! window host in shared `IOSurface`s, paced so that the guest never waits for a window.
//!
//! Which task has a window and where each display's frames go are the shared window manager's
//! rules (`dsa_host_core::compositor::window_manager`), the same as on every host; `run`
//! carries them out on a Mac.
//!
//! - [`frame_slots`]: the pacing of one task's frames between renderer and window host.
//! - [`launch`]: starting an app's window host from its bundle.
//! - [`covers`]: which task windows their window hosts say are covered.
//! - [`program_end`]: how an app's window program ended, and whether it crashed.
//! - [`settings_links`]: the links that open DSA's settings app at a page.
//! - `hosts`, `present`, `screens`, `graphics`, `run` (macOS only): the window hosts'
//!   connections, the frames' way to them, the screens, the graphics streams, and the loop
//!   that runs it all.
//! - `clipboard` (macOS only): the clipboard between the user's pasteboard and their Android.
//! - `shared_folders` (macOS only): the user's folders, opened for their Android with their consent.
//! - `workspace` (macOS only): what the Mac says of the apps that run.
//! - `notifications` (macOS only): the user's notifications, and DSA's own news about updates,
//!   in the Notification Center.
//! - [`widget_panels`]: what a widget's panel is on the desktop, its units, input and menu
//!   (platform neutral); `widgets` (macOS only): the panels themselves.

pub use dsx_window::wm::{covers, frame_slots, program_end, widget_panels};
pub mod launch;
pub mod settings_links;

#[cfg(target_os = "macos")]
pub mod clipboard;
#[cfg(target_os = "macos")]
pub mod graphics;
#[cfg(target_os = "macos")]
pub mod hosts;
#[cfg(target_os = "macos")]
pub use dsx_window::wm::manager;
#[cfg(target_os = "macos")]
pub mod notifications;
#[cfg(target_os = "macos")]
pub use dsx_window::wm::present;
#[cfg(target_os = "macos")]
pub mod run;
#[cfg(target_os = "macos")]
pub use dsx_window::wm::screens;
#[cfg(target_os = "macos")]
pub mod shared_folders;
#[cfg(target_os = "macos")]
pub use dsx_window::wm::widgets;
#[cfg(target_os = "macos")]
pub mod workspace;

/// Writes a line to the window manager's log (standard error, which its launchd agent keeps
/// in `logs/dsa-wm.log` in the user's DSA folder).
pub fn log(line: &str) {
    eprintln!("dsa-wm: {line}");
}
