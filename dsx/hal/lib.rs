//! Devices behind the guest's HAL: what the host lends the guest, and each host's way of
//! reaching it.
//!
//! The plain files hold what every host shares: the device's rules, the messages it takes and
//! the state it keeps. A file with a host's suffix reaches that host's own device (`.mingw.rs`
//! Windows, `.linux.rs` Linux, `.macos.rs` macOS) and appears as the module `host` of the
//! device it serves. When two hosts reach a device with the same kind of call, the plain file
//! keeps all but the call itself, as a function that takes the call from the host.
//!
//! - [`dns`]: the guest's DNS, answered by the host's resolver.
//! - [`host_certificates`]: the root certificates a user or an administrator added to the host,
//!   which the guest trusts beside its own.
//! - [`power_hints`]: the guest's power hints, and how hard the host runs its processors.

pub mod dns;
pub mod host_certificates;
pub mod power_hints;
