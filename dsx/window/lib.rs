//! The shared core's window layer: one host window for each guest window, and what the user
//! does in it.
//!
//! - [`compositor`]: the rules a task window's frames follow on their way to the screen.
//! - [`ime`]: text input through the host's input method in a task's window.
//! - [`keys`]: key input in a task's window, as the guest task receives it.
//! - [`still_frames`]: when a stream of frames has stopped, with one timer and no cost per
//!   frame.
//! - [`text_edit`]: where two versions of a text differ, as an editor tells the other side
//!   what a person typed.
//! - [`touch_gestures`]: whether the user's window manager can turn the host's own touch
//!   gestures off while a task window is in front.
//!
//! This layer names no guest and no subsystem. The rest of the window code still lives in the
//! subsystem and moves here a piece at a time.

pub mod compositor;
pub mod ime;
pub mod keys;
pub mod still_frames;
pub mod text_edit;
pub mod touch_gestures;
