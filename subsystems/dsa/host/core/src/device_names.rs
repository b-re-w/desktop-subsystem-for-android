//! The names the guest finds the programs of the host by: each is a device of the guest's kernel,
//! `/dev/host-<name>`. The image gives each device its owner and label, so these are the image's
//! names too.

pub const CONTROL: &str = "control";
pub const LOG: &str = "log";
/// A connection for each shell of the host's terminal (`crate::terminal`).
pub const SHELL: &str = "shell";
pub const KEYMINT: &str = "keymint";
pub const ADB: &str = "adb";
pub const GRAPHICS: &str = "graphics";
pub const GRAPHICS_PROCESS: &str = "graphics-process";
pub const AUDIO: &str = "audio";
pub const VIDEO: &str = "video";
pub const CAMERA: &str = "camera";
pub const SENSORS: &str = "sensors";
/// Android's whole file tree, which the guest serves to the host's file view.
pub const FILES: &str = "files";
/// The memory of each document an app prints, which the agent makes on a connection of its
/// own and the window manager takes (`crate::print_link`).
pub const PRINT: &str = "print";
/// The graphics memory the guest's kernel makes for the renderer and lends it, piece by
/// piece (`crate::graphics_link`).
pub const GRAPHICS_MEMORY: &str = "graphics-memory";
