//! What the desktop shows of the Android apps, and what it hands them.
//!
//! - [`desktop_entry`]: a launcher entry and an icon for each installed app, so the apps sit
//!   in the desktop's app menu and its dock as themselves.
//! - [`notifications`]: the guest's notifications as the desktop's
//!   (`org.freedesktop.Notifications`), and the user's clicks back.
//! - [`png`]: PNG images in and out, for the title bar icons and screenshots.
//! - [`pin_shortcuts`]: an app's request to pin a shortcut, asked as a notification.
//! - [`dbus`]: the session bus side of the notifications (Linux only).
//! - [`status_item`]: DSA's own icon in the panel, with [Stop all] and [Start] (Linux only).

pub mod desktop_entry;
pub mod notifications;
pub mod pin_shortcuts;
pub mod png;

#[cfg(target_os = "linux")]
pub mod dbus;
#[cfg(target_os = "linux")]
pub mod status_item;
