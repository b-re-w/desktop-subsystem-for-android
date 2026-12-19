//! The window manager's rules (the shared core's), tested with Android's apps through a fake
//! platform.

pub use dsx_window::compositor::window_manager::*;

#[cfg(test)]
#[path = "window_manager_tests.rs"]
mod tests;
