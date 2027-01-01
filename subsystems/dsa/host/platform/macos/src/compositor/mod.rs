//! Task windows on macOS: one `NSWindow` per Android task.
//!
//! Each app's windows belong to its window host ([`window_host`]), a copy of
//! `dsa-app-window` inside the app's own bundle, so the Dock shows each app as itself. The
//! window manager (`dsa-wm`, [`crate::wm`]) runs gfxstream's host renderer ([`renderer`]),
//! which copies each task's frames on the GPU into shared `IOSurface`s ([`surface`]), or
//! reads them back where it cannot; the surfaces reach the window host as Mach ports
//! ([`surface_port`]) and the window host shows them.
//!
//! Each window's content view is backed by a `CAMetalLayer`. A frame is copied on the GPU
//! from its surface into the layer's next drawable and presented; the drawable is the size
//! of the frame's content and the layer never scales it, so while the guest catches up with
//! a resize the window shows the last frame one to one rather than stretched ([`sizing`]).

pub use dsx_window::compositor::{frame_gate, sizing, title_bar};
// The frames read back, the frame surfaces and their Mach messages are the shared core's.
pub use dsx_window::compositor::read_back_frames as frames;
pub use dsx_window::compositor::screenshot;
pub use dsx_window::compositor::window_menu_bar as window_menu;

#[cfg(target_os = "macos")]
pub mod dock_menu;
#[cfg(target_os = "macos")]
pub use dsx_renderer::adapter as renderer;
#[cfg(target_os = "macos")]
pub use dsx_window::compositor::key_map;
#[cfg(target_os = "macos")]
pub use dsx_window::compositor::menu_bar;
#[cfg(target_os = "macos")]
pub use dsx_window::compositor::metal;
#[cfg(target_os = "macos")]
pub mod starting_splash;
#[cfg(target_os = "macos")]
pub use dsx_window::compositor::window;
#[cfg(target_os = "macos")]
pub mod window_host;
#[cfg(target_os = "macos")]
pub use dsx_window::compositor::{surface, surface_port};
