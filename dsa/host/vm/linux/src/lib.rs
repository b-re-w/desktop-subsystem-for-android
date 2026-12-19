//! The VM structure on Linux: the user's Android in its own lightweight VM, run by crosvm under
//! KVM ([`crosvm`], [`crosvm_control`], [`launcher`]), with its network ([`network`]), its
//! console ([`console`]), what it boots from an image folder and each user's disk ([`image`]),
//! its vsock ports ([`vsock`]), and its processors' pace and working set ([`performance`],
//! [`vm_working_set`]).
//!
//! The Linux host (`dsa-host-linux`) depends on this crate and re-exports each module under its
//! old name; this crate never depends on the host. The users the service acts for
//! (`dsa_host_unix::users`) are shared with it.

#[cfg(target_os = "linux")]
pub(crate) use dsa_host_unix::users;

pub mod console;
pub mod crosvm;
#[cfg(target_os = "linux")]
pub mod crosvm_control;
pub mod image;
#[cfg(target_os = "linux")]
pub mod launcher;
pub mod network;
#[cfg(target_os = "linux")]
pub mod performance;
pub mod vm_working_set;
#[cfg(target_os = "linux")]
pub mod vsock;

/// This build's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
