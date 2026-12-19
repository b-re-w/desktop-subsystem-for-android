//! What a window manager keeps of the window programs it starts and the frames it hands them,
//! on a host where each app's windows are another program's (macOS), and the shared window
//! manager's platform where they are its own (a Wayland desktop).
//!
//! - [`frame_slots`]: the pacing of one task's frames between renderer and window host.
//! - [`covers`]: which task windows their window hosts say are covered.
//! - [`frame_sink`]: where a renderer's frames go.
//! - [`hosts`]: the window manager's end of the window hosts' connections; their listener is
//!   its `.macos.rs` adapter.
//! - `manager` (macOS only): the shared window manager's platform on a Mac, and its loop;
//!   (Linux only) the Wayland desktop's windows as that platform's, and what the loop hands the
//!   manager from the desktop.
//! - [`own_windows`]: the shared window manager's platform where the task windows are drawn in
//!   the window manager's own process, with no window program.
//! - `present`, `screens` (macOS only): each task window's frames on their way to its window
//!   host, and the screens with the title bar band on each.
//! - [`widget_panels`]: what a widget's panel is on the desktop, its units, input and menu;
//!   `widgets` (macOS only): the panels themselves.
//! - [`program_end`]: how an app's window program ended, and whether it crashed; the macOS
//!   kqueue that hears it is its `.macos.rs` adapter.

pub mod covers;
pub mod frame_sink;
pub mod frame_slots;
pub mod hosts;
#[cfg(target_os = "macos")]
#[path = "wm/manager.macos.rs"]
pub mod manager;
#[cfg(target_os = "linux")]
#[path = "wm/manager.linux.rs"]
pub mod manager;
pub mod own_windows;
#[cfg(target_os = "macos")]
#[path = "wm/present.macos.rs"]
pub mod present;
pub mod program_end;
#[cfg(target_os = "macos")]
#[path = "wm/screens.macos.rs"]
pub mod screens;
pub mod widget_panels;
#[cfg(target_os = "macos")]
#[path = "wm/widgets.macos.rs"]
pub mod widgets;
