//! The VM structure on macOS: the user's Android in its own lightweight VM on Apple's
//! Virtualization framework ([`vz`], [`android_vm`]), what the VM is made of ([`vm_config`],
//! [`cmdline`]), the user's disk ([`user_disk`]), the memory it shares for printing
//! ([`print_region`]), its vsock connections ([`vsock`]) and its working set
//! ([`vm_working_set`]).
//!
//! The macOS host (`dsa-host-macos`) depends on this crate and re-exports each module under its
//! old name; this crate never depends on the host. What only the host knows (how to find the
//! VM's process and read its memory) it hands in.

pub(crate) use dsa_host_unix::vhdx;

pub mod cmdline;
pub mod print_region;
pub mod user_disk;
pub mod vm_config;

#[cfg(target_os = "macos")]
pub mod android_vm;
#[cfg(target_os = "macos")]
pub mod vm_working_set;
#[cfg(target_os = "macos")]
pub mod vsock;
#[cfg(target_os = "macos")]
pub mod vz;
