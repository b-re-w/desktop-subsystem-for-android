//! The window manager's side of the app window hosts (the shared core's), with DSA's names,
//! its window hosts' pipe and its settings app.

pub use dsx_window::compositor::hosts::*;

use dsa_host_core::tasks::AppInfo;

/// [`ManagerEventOf`] DSA's apps.
pub type ManagerEvent = ManagerEventOf<AppInfo>;

/// [`ManagerWakeOf`] DSA's apps.
pub type ManagerWake = ManagerWakeOf<AppInfo>;

/// DSA's window manager: `dsa-wm`, DSA's window names and DSA's display model.
pub const DSA_HOSTS_LOOKS: HostsLooks = HostsLooks {
    build: "dsa-wm",
    names: &crate::window_names::DSA_WINDOW_NAMES,
    model: &dsa_host_core::DISPLAY_MODEL,
};

/// The name of the pipe the window hosts of session `session` dial.
pub fn pipe_name(session: u32) -> String {
    format!("dsa-wm-pc-test-{session}")
}

/// Opens DSA's settings (the settings app installed beside this window manager) on the Apps
/// page at `package`, as the system menu's App info does. The settings app runs on its own;
/// nothing waits for it.
pub(crate) fn open_app_page(package: &str) -> Result<(), String> {
    let program =
        crate::start_menu::default_uninstaller().ok_or("the settings app's place is not known")?;
    // The user asked for it in a window, which passed its right to take the foreground here.
    dsa_host_core::links::open_app_page_with(&program, package).map(|process| {
        crate::foreground::pass_to(process);
    })
}

/// Opens DSA's settings on the Widgets page as the picker of a widget that joins the stack of
/// widget `stack_with`, as a widget's Create widget stack does. The settings app runs on its
/// own; nothing waits for it.
pub(crate) fn open_widget_picker(stack_with: i32) -> Result<(), String> {
    let program =
        crate::start_menu::default_uninstaller().ok_or("the settings app's place is not known")?;
    // The user asked for it in a widget or a window, which passed its right to take the
    // foreground here.
    dsa_host_core::links::open_widget_picker_with(&program, stack_with).map(|process| {
        crate::foreground::pass_to(process);
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn fr22_app_info_opens_the_apps_page_at_the_app() {
        assert_eq!(
            dsa_host_core::links::app_page_arguments("com.example.clock"),
            ["--page", "apps", "--app", "com.example.clock"].map(String::from)
        );
    }
}
