//! Passing the right to take the foreground (the shared core's), to DSA's window manager, which
//! DSA's windows find by DSA's names ([`DSA_WINDOW_NAMES`]).

use crate::window_names::DSA_WINDOW_NAMES;

pub use dsx_window::foreground::*;

/// The class of DSA's window manager's hidden top-level window that hears Windows' settings
/// change. There is one window manager in a session, so the window of this class names its
/// process. DSA Settings and the APK installer look for the same name.
pub const WINDOW_MANAGER_CLASS: &str = DSA_WINDOW_NAMES.window_manager_class;

/// DSA's window manager's process in this session, while it runs.
pub fn window_manager_process_id() -> Option<u32> {
    window_manager_process_id_of(&DSA_WINDOW_NAMES)
}

/// Passes this process's right to take the foreground to DSA's window manager.
pub fn pass_to_window_manager() -> bool {
    pass_to_window_manager_of(&DSA_WINDOW_NAMES)
}

/// The ID of DSA's message that passes the right to take the foreground to its window manager.
pub fn pass_to_window_manager_message() -> u32 {
    pass_to_window_manager_message_of(&DSA_WINDOW_NAMES)
}

/// [`take_from_foreground_task_window_of`] DSA's task windows.
pub fn take_from_foreground_task_window(opener: u32, is_window_host: impl Fn(u32) -> bool) -> bool {
    take_from_foreground_task_window_of(&DSA_WINDOW_NAMES, opener, is_window_host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr3_the_window_manager_is_named_by_the_class_dsa_settings_looks_for() {
        // DSA Settings and the APK installer find the window manager by this name too.
        assert_eq!(WINDOW_MANAGER_CLASS, "DsaSystemSettings");
    }
}
