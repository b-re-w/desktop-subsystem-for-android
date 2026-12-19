//! Input in a task window on macOS: the shared core's.
//!
//! - [`drag_out`]: when an app's drag out of its window is over, with file promises.
//! - [`keys`]: virtual key codes and modifier flags as the guest's keys and locks.
//! - [`pointer`]: the mouse, the trackpad and the pen as window input.
//! - [`text_input`]: the input method's `NSTextInputClient` calls as compositions and commits.
//! - `view` (macOS only): the content view that receives all of it.
//! - `drag_source` (macOS only): an app's drag out of its window as an AppKit drag.
//! - `pointer_lock` (macOS only): hiding and holding the pointer for an app's pointer capture.

pub use dsx_window::input::{drag_out, keys, pointer, text_input};

#[cfg(target_os = "macos")]
pub use dsx_window::input::{drag_source, pointer_lock, view};
