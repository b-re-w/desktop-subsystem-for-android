//! The window manager's platform where the task windows are its own (the shared core's),
//! tested with Android's apps through a fake desktop.

pub use dsx_window::wm::own_windows::*;

#[cfg(test)]
#[path = "own_windows_tests.rs"]
mod tests;
