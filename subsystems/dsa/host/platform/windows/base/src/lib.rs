//! What the Windows host and the Windows part of the VM structure both use: GUIDs, named pipes
//! and their handles, stop events, the service manager, the host's paths and the users'
//! profiles, the computer's power, the console log, COM security for the service's device
//! host, and where the running guest is ([`guest_address`]) with the listener that follows it
//! ([`vm_listener`]).
//!
//! The Windows host (`dsa-host-windows`) re-exports each module under its old name, so its
//! code reaches them as before; the VM structure's Windows crate (`dsa-host-vm-windows`) uses
//! them without depending on the rest of the host.

/// The DSA release this program belongs to. The installer build sets `DSA_VERSION` to the
/// release's version; a plain `cargo build` falls back to the crate's version.
pub const VERSION: &str = match option_env!("DSA_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[cfg(windows)]
pub mod account;
pub mod background_thread;
pub mod com_security;
pub mod console_log;
#[cfg(windows)]
pub mod folder_access;
pub mod guest_address;
pub mod guid;
pub mod paths;
#[cfg(windows)]
pub mod pipe;
pub mod power;
#[cfg(windows)]
pub mod profile;
#[cfg(windows)]
pub mod scm;
#[cfg(windows)]
pub mod sparse_file;
#[cfg(windows)]
pub mod stop_event;
pub mod vm_listener;
