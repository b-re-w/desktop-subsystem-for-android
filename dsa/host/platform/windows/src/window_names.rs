//! DSA's names for its windows on a Windows desktop ([`WindowNames`] is the shared core's).

pub use dsx_window::window_names::WindowNames;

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
    quit_event: r"Local\DSA_WindowManager_Quit",
    thread_prefix: "dsa",
    class_prefix: "Dsa",
};
