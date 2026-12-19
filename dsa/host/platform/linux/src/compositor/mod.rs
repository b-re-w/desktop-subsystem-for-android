//! The Linux compositor: one Wayland toplevel per Android task.
//!
//! - [`toplevel`]: a task window's sizes, scale, mode and title bar, with no Wayland in it.
//! - [`frames`]: the task frames the renderer reads back, on their way to the windows.
//! - [`dmabuf_read`]: GPU frames read back to memory in any layout, for the title bar's band
//!   and a screenshot (Linux only).
//! - [`wayland`]: the toplevels, their buffers and the seat (Linux only).
//! - [`gfxstream`]: the host renderer and the guest's graphics streams (Linux only).
//! - [`title_bar`]: what a task window's title bar shows and what its points do.
//! - [`window_menu`]: a task window's menu, its items and how it is drawn.
//! - [`widget_menu`]: a widget window's menu, laid out and drawn as the window menu is.
//! - [`widget_windows`]: what a widget window is on this desktop, and its units and input.
//! - [`text`]: text for the title bar and the menu, drawn with Pango (Linux only).
//! - [`session`]: what ties them to the DSA service (Linux only).

// A task window's parts with no Wayland in them, and the frames' and the text's own Linux code,
// are the shared window layer's.
#[cfg(target_os = "linux")]
pub use dsx_window::compositor::{dmabuf_read, text};
pub use dsx_window::compositor::{
    drawn_title_bar as title_bar, drawn_widget_menu as widget_menu,
    drawn_window_menu as window_menu, task_frames as frames, toplevel, widget_windows,
};

#[cfg(target_os = "linux")]
pub mod gfxstream;
#[cfg(target_os = "linux")]
pub mod session;
#[cfg(target_os = "linux")]
pub mod starting_splash;
// The Wayland desktop and the X11 picture-in-picture windows are the shared window layer's.
#[cfg(target_os = "linux")]
pub use dsx_window::compositor::{wayland, x11_pip};
