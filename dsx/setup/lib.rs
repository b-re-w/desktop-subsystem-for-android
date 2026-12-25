//! What a subsystem's setup sets on the computer, for every subsystem alike. Each one gives its
//! own names, words and programs.
//!
//! - [`firewall`]: who may connect to the servers of a guest, decided at the installation.
//! - [`virtualization`]: what keeps the computer's hypervisor off.
//! - [`virtualization_fix`]: turning it on, once the user approved what changes.
pub mod firewall;
pub mod virtualization;
pub mod virtualization_fix;
