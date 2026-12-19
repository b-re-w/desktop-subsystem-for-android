//! Shows a task's frames in its window (the shared core's), with DSA's looks.

pub use dsx_window::compositor::present::*;

/// DSA's windows: its window names, Android's splash colours, and the dark mode the system
/// settings read.
pub const DSA_WINDOW_LOOKS: WindowLooks = WindowLooks {
    names: &crate::window_names::DSA_WINDOW_NAMES,
    model: &dsa_host_core::DISPLAY_MODEL,
    dark_mode: dsa_dark_mode,
};

fn dsa_dark_mode() -> bool {
    super::system_settings::read().dark_mode
}
