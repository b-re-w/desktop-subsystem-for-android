//! A guest's tasks and apps as the local API carries them.

use std::fmt::Debug;

use dsx_protocol::host_api::types;
use dsx_window::tasks::{AppShortcut, TableApp};

/// What the subsystem knows of one of its guest's apps, and how it travels in the local API's
/// messages, where every guest's apps take the same message.
pub trait GuestApp: TableApp + Debug + Send + Sync + 'static {
    /// The app as the local API's message carries it.
    fn to_wire(self) -> types::AppInfo;
    /// The app the local API's message `app` describes.
    fn from_wire(app: types::AppInfo) -> Self;
}

/// A launcher shortcut of an app as the local API's message carries it.
pub fn shortcut_to_wire(shortcut: AppShortcut) -> types::AppShortcut {
    types::AppShortcut {
        id: shortcut.id,
        short_label: shortcut.short_label,
        long_label: shortcut.long_label,
        icon_png: shortcut.icon_png,
        rank: shortcut.rank,
        manifest: shortcut.manifest,
        dynamic: shortcut.dynamic,
        pinned: shortcut.pinned,
    }
}

/// The launcher shortcut the local API's message `shortcut` describes.
pub fn shortcut_from_wire(shortcut: types::AppShortcut) -> AppShortcut {
    AppShortcut {
        id: shortcut.id,
        short_label: shortcut.short_label,
        long_label: shortcut.long_label,
        icon_png: shortcut.icon_png,
        rank: shortcut.rank,
        manifest: shortcut.manifest,
        dynamic: shortcut.dynamic,
        pinned: shortcut.pinned,
    }
}
