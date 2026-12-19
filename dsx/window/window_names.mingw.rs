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
    /// The event, in the user's session, that ends the window manager when it is set. It
    /// exists exactly while a window manager runs in the session.
    pub quit_event: &'static str,
    /// What the names of the window code's threads start with.
    pub thread_prefix: &'static str,
    /// What the classes of the window code's other windows (its message window, overlays and
    /// splashes) start with.
    pub class_prefix: &'static str,
}

impl WindowNames {
    /// The name of the window code's thread `what`: the prefix, a dash and `what`.
    pub fn thread(&self, what: &str) -> String {
        format!("{}-{what}", self.thread_prefix)
    }

    /// The class of the window code's window `what`: the class prefix and `what`, as the
    /// NUL-terminated UTF-16 a window class is registered under.
    pub fn class(&self, what: &str) -> Vec<u16> {
        format!("{}{what}", self.class_prefix)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }
}
