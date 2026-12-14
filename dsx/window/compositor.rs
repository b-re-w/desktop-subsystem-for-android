//! The rules a task window's frames follow on their way to the screen.
//!
//! [`blank_windows`] closes a window that outlived a window manager restart but only shows an
//! empty frame, [`early_frames`] keeps a task's first frames until its window host connects,
//! [`frame_buffers`] keeps a window's buffers at one size while it is resized,
//! [`frame_requests`] asks the guest for a task's frame when a window has none yet,
//! [`idle_device`] says when the graphics device is let go of and made again,
//! [`resize_latency`] measures how long a resized window waits for a frame of its new size,
//! [`visible_change`] says when a press first visibly changes a window, and
//! [`window_buffers`] what a window holds in buffers of its size.

pub mod blank_windows;
pub mod early_frames;
pub mod frame_buffers;
pub mod frame_requests;
pub mod idle_device;
pub mod resize_latency;
pub mod visible_change;
pub mod window_buffers;
