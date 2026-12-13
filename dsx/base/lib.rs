//! Small tools every layer of the shared core uses and that belong to none of them.
//!
//! Nothing here knows which guest runs, and nothing here depends on another package of the
//! core. The plain files are the same on every host; a file with a host's suffix is that
//! host's own.
//!
//! - [`color`]: colors as the hosts draw them.
//! - `dbus` (Linux): D-Bus proxies, the desktop portal's requests, and what a failed call means.
//! - [`hex`]: bytes as lower-case hexadecimal text.
//! - [`identity`]: the names a subsystem goes by, which the core shows for it.
//! - `objc` (macOS): the part of the Objective-C runtime, Foundation and libdispatch the
//!   host calls.
//! - [`percent`]: percent-encoded text.
//! - `permissions` (macOS): the user's permission for the camera and the microphone.
//! - `security` (macOS): the part of CoreFoundation and Security.framework the host calls.
//! - `user` (Windows): the host's users, their tokens and the sessions they are signed in to.
//! - `wait` (Windows): timed waits on kernel objects that never end before their deadline.

pub mod color;
#[cfg(target_os = "linux")]
#[path = "dbus.linux.rs"]
pub mod dbus;
pub mod hex;
pub mod identity;
#[cfg(target_os = "macos")]
#[path = "objc.macos.rs"]
pub mod objc;
pub mod percent;
#[cfg(target_os = "macos")]
#[path = "permissions.macos.rs"]
pub mod permissions;
#[cfg(target_os = "macos")]
#[path = "security.macos.rs"]
pub mod security;
#[cfg(windows)]
#[path = "user.mingw.rs"]
pub mod user;
#[cfg(windows)]
#[path = "wait.mingw.rs"]
pub mod wait;
