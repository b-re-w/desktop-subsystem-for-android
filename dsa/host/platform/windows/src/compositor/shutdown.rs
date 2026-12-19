//! The window manager's sign-out and quit listener (the shared core's), with DSA's quit event.

pub use dsx_window::compositor::shutdown::*;

/// DSA's quit event ([`dsx_window::window_names::WindowNames::quit_event`]). The notification
/// area icon's [Stop all] sets it once Android is stopped.
pub const QUIT_EVENT: &str = crate::window_names::DSA_WINDOW_NAMES.quit_event;
