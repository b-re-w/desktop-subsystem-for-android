//! The Linux host: each user's Android, whose kernel is a program of this host, the host's
//! devices lent to it, and the display, input and desktop shell.
//!
//! [`compositor`] shows each Android task in a Wayland toplevel of its own, with the task's
//! frames from gfxstream's host renderer, which runs in a process of its own (`renderer`,
//! `dsa-gfx`), and runs the window rules the Windows host shares
//! (`dsa_host_core::compositor`). [`input`] turns the seat's keyboard, pointer, touch, pen,
//! input method and game controllers into the guest's input. [`shell`] gives the desktop
//! what it shows of the apps: launcher entries and icons, notifications, the clipboard and
//! dropped files.
//!
//! [`accessibility`] exports each task window's Android UI as an AT-SPI tree, with the title
//! bar's buttons, for screen readers and other accessibility clients.
//!
//! [`interface_language`] picks the language the host's own words are shown in from the
//! session's locale, as gettext does.
//!
//! The service:
//! - `kernel_android`: starts each user's Android and serves it, and says where the user's own
//!   programs (the renderer, the print dialog) serve its kernel;
//! - [`service`]: the system service behind `/run/dsa/host.sock`, one session per user
//!   (`dsa-linux-hostd`), and [`sensor_buffers`], the IIO sensor buffers it sets up and lends
//!   to each user's Android, which reads them as [`iio_scan`] lays their samples out;
//! - [`root_approval`]: the administrator prompt an Android app's root request waits for,
//!   through polkit in the user's desktop session, with longer to answer while a screen
//!   reader runs there (`screen_reader`);
//! - [`secret_service`]: each user's backup key, kept in their Secret Service through a
//!   helper that runs as them, and their KeyMint root key where no TPM 2.0 works;
//! - [`tpm2`]: each user's KeyMint root key, sealed by the computer's TPM 2.0 through the
//!   kernel's resource manager;
//! - `host_services`: the app data backup in `~/DSA Backup`, the passkey check and the
//!   KeyMint root key each user's session serves, and [`host_certificates`], the root
//!   certificates an administrator added to the system's store, which Android trusts too.
//!
//! The rules are plain functions and types, tested on every host. The parts that talk to
//! the window system, the buses, the devices and the kernel build on Linux only, so the workspace
//! builds everywhere.

pub mod accessibility;
#[cfg(target_os = "linux")]
pub mod adb_discovery;
pub mod compositor;
pub mod computer_identity;
pub mod config;
#[cfg(target_os = "linux")]
pub mod devices;
pub mod fetch;
#[cfg(target_os = "linux")]
pub use dsx_hal::host_certificates::host as host_certificates;
pub mod host_lock;
#[cfg(target_os = "linux")]
pub mod host_services;
pub use dsx_hal::iio_scan;
pub mod input;
pub mod interface_language;
#[cfg(target_os = "linux")]
pub mod kernel_android;
#[cfg(target_os = "linux")]
pub mod memory;
pub mod monitor_density;
pub mod monitor_refresh;
#[cfg(target_os = "linux")]
pub mod monitors;
#[cfg(target_os = "linux")]
pub mod org_policy;
pub mod package_updates;
pub mod polkit_record;
#[cfg(target_os = "linux")]
pub mod renderer;
pub mod root_approval;
#[cfg(target_os = "linux")]
pub mod screen_reader;
pub mod secret_service;
#[cfg(target_os = "linux")]
pub mod sensor_buffers;
#[cfg(target_os = "linux")]
pub mod service;
#[cfg(target_os = "linux")]
mod service_ready;
pub mod shell;
pub mod tpm2;
#[cfg(target_os = "linux")]
pub use dsa_host_unix::users;
#[cfg(target_os = "linux")]
pub mod vm_leftovers;
#[cfg(target_os = "linux")]
pub mod window_manager;

/// This build's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
