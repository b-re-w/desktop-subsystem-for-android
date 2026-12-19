//! The names a subsystem's windows and window manager go by on a Windows desktop: the classes,
//! window properties, registered messages and events other processes of the user find them by,
//! and the prefix of the threads they run. A subsystem fills one [`WindowNames`] once, as a
//! `const`, and hands it to the window code that registers or looks for them.

/// The names of one subsystem's windows on a Windows desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowNames {
    /// The class of every task window.
    pub task_window_class: &'static str,
    /// The window property that says which task a window shows (its ID plus one).
    pub task_property: &'static str,
    /// The window property that says when a window presented its first frame.
    pub first_frame_property: &'static str,
    /// The window property that says when a window's first frame was shown on the screen.
    pub first_shown_property: &'static str,
    /// The registered message that tells a task window a press is coming at a point.
    pub trace_press_message: &'static str,
    /// The event that says a task window of this session changed what it says about itself.
    pub marks_event: &'static str,
    /// The class of the window manager's hidden top-level window, which names its process.
    pub window_manager_class: &'static str,
    /// The registered message that asks the task window in front to pass its right to take
    /// the foreground to the window manager.
    pub pass_to_window_manager: &'static str,
    /// What the names of the window code's threads start with.
    pub thread_prefix: &'static str,
}

impl WindowNames {
    /// The name of the window code's thread `what`: the prefix, a dash and `what`.
    pub fn thread(&self, what: &str) -> String {
        format!("{}-{what}", self.thread_prefix)
    }
}

/// DSA's names.
pub const DSA_WINDOW_NAMES: WindowNames = WindowNames {
    task_window_class: "DsaAppWindow",
    task_property: "DsaTaskId",
    first_frame_property: "DsaFirstFramePresented",
    first_shown_property: "DsaFirstFrameShown",
    trace_press_message: "DsaTracePress",
    marks_event: r"Local\dsa-window-marks",
    window_manager_class: "DsaSystemSettings",
    pass_to_window_manager: "DsaPassForegroundToWindowManager",
    thread_prefix: "dsa",
};
