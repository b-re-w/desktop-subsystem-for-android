//! What DSA's task windows say about themselves (the shared core's window marks), under DSA's
//! names ([`DSA_WINDOW_NAMES`]).

use std::time::Duration;

use crate::window_names::DSA_WINDOW_NAMES;

pub use dsx_window::compositor::window_marks::*;
use dsx_window::widget_windows::ScreenRect;

/// The class of every DSA task window.
pub const TASK_WINDOW_CLASS: &str = DSA_WINDOW_NAMES.task_window_class;
/// When a DSA window presented its first frame.
pub const FIRST_FRAME_PROPERTY: &str = DSA_WINDOW_NAMES.first_frame_property;
/// When a DSA window's first frame was shown on the screen, at the vertical blank.
pub const FIRST_SHOWN_PROPERTY: &str = DSA_WINDOW_NAMES.first_shown_property;
/// The registered message number of the message that tells a DSA task window a press is coming.
pub fn trace_press_message() -> u32 {
    trace_press_message_of(&DSA_WINDOW_NAMES)
}

/// Says on the DSA window `hwnd` that it shows task `task_id`.
pub fn mark_task(hwnd: isize, task_id: i32) {
    mark_task_of(&DSA_WINDOW_NAMES, hwnd, task_id)
}

/// Says on the DSA window `hwnd` that `name` happened at `at` on the host clock.
pub fn mark_time(hwnd: isize, name: &str, at: Duration) {
    mark_time_of(&DSA_WINDOW_NAMES, hwnd, name, at)
}

/// The watch of this session's DSA task windows.
pub fn marks_changed() -> Result<MarksChanged, String> {
    MarksChanged::of(&DSA_WINDOW_NAMES)
}

/// The windows of every DSA task window host of this desktop, with the task each shows.
pub fn task_windows() -> Vec<(isize, i32)> {
    task_windows_of(&DSA_WINDOW_NAMES)
}

/// The DSA window of task `task_id`, when one is open.
pub fn task_window(task_id: i32) -> Option<isize> {
    task_window_of(&DSA_WINDOW_NAMES, task_id)
}

/// Where the DSA window of task `task_id` is on the desktop, while the user can see it.
pub fn seen_at(task_id: i32) -> Option<ScreenRect> {
    seen_at_of(&DSA_WINDOW_NAMES, task_id)
}

/// Tells the DSA window of task `task_id` that a press is coming at `point` in guest pixels.
pub fn trace_press(task_id: i32, point: (u32, u32)) -> bool {
    trace_press_of(&DSA_WINDOW_NAMES, task_id, point)
}
