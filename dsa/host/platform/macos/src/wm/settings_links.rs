//! The links that open DSA's settings app (DSA.app) at a page, as a task window's App Info and a
//! widget's Create widget stack do. The settings app takes its URL scheme whether it runs
//! already (in the menu bar) or has to start.

use dsa_host_core::compositor::window_hosts::is_valid_package;

/// The URL scheme DSA's settings app (DSA.app) opens, which a running copy receives too.
pub const SETTINGS_SCHEME: &str = "dsa-settings";

/// The link that opens DSA's settings on the Apps page with `package`'s row in view, as a
/// task window's App Info does: `dsa-settings://apps/com.example.notes`. `None` for a name
/// that is no package, which never reaches the settings app.
pub fn app_page_url(package: &str) -> Option<String> {
    is_valid_package(package).then(|| format!("{SETTINGS_SCHEME}://apps/{package}"))
}

/// The link that opens DSA's settings on the Widgets page as the picker of a widget that joins
/// the stack of widget `stack_with`, as a widget's Create widget stack does:
/// `dsa-settings://widgets?stack-with=12`. `None` for an ID that is no widget's.
pub fn widget_picker_url(stack_with: i32) -> Option<String> {
    (stack_with > 0).then(|| format!("{SETTINGS_SCHEME}://widgets?stack-with={stack_with}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGE: &str = "com.example.notes";

    #[test]
    fn fr12_create_widget_stack_opens_the_settings_widget_picker() {
        assert_eq!(
            widget_picker_url(12).as_deref(),
            Some("dsa-settings://widgets?stack-with=12")
        );
        assert_eq!(widget_picker_url(0), None);
        assert_eq!(widget_picker_url(-4), None);
    }

    #[test]
    fn fr22_app_info_opens_the_settings_apps_page_at_the_app() {
        assert_eq!(
            app_page_url(PACKAGE).as_deref(),
            Some("dsa-settings://apps/com.example.notes")
        );
        assert_eq!(app_page_url("../evil"), None);
        assert_eq!(app_page_url("notes"), None);
    }
}
