//! What a task window's UI Automation tree says about each Android accessibility node (the
//! shared core's answers), with Android's role for the node.

use dsa_host_core::accessibility::{GuestRole, Node};

pub use dsx_window::ui_automation::*;

/// [`patterns_for`] an Android node.
pub fn patterns_of(node: &Node) -> Vec<Pattern> {
    patterns_for(node, node.role())
}

/// [`is_control_element_for`] an Android node.
pub fn is_control_element(node: &Node, name: &str) -> bool {
    is_control_element_for(node, node.role(), name)
}

/// [`is_content_element_for`] an Android node.
pub fn is_content_element(node: &Node, name: &str) -> bool {
    is_content_element_for(node, node.role(), name)
}

/// What DSA's windows' UI Automation trees say of Android: the role Android's classes give a
/// node, the framework every node belongs to, and DSA's window names.
#[cfg(windows)]
pub const DSA_TREE_LOOKS: TreeLooks = TreeLooks {
    role: android_role,
    framework: "Android",
    description: "Desktop Subsystem for Android",
    toast_activity: "dsa.android.toast",
    announcement_activity: "dsa.android.announcement",
    names: &crate::window_names::DSA_WINDOW_NAMES,
};

#[cfg(windows)]
fn android_role(node: &Node) -> dsa_host_core::accessibility::Role {
    node.role()
}
