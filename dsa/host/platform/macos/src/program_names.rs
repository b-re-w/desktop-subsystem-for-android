//! The names DSA's macOS window programs go by: their Objective-C classes start with `DSA`, and
//! their threads and log lines with the program's name.

use dsx_window::program_names::ProgramNames;

/// The names of `dsa-app-window`, the window host of an app's windows.
pub const APP_WINDOW_NAMES: ProgramNames = ProgramNames {
    class_prefix: "DSA",
    program: "dsa-app-window",
};

/// The names of `dsa-wm`, the window manager.
pub const WM_NAMES: ProgramNames = ProgramNames {
    class_prefix: "DSA",
    program: "dsa-wm",
};
