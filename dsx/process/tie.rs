//! A guest process's life, tied to the kernel's process.
//!
//! A guest process is nothing without its kernel: its code can only ask, and nobody answers.
//! So it must not outlive the kernel's process, however that ends, and the kernel's process
//! cannot be the one to see to it, since a process that is killed runs nothing more. The host
//! is asked to do it instead: it ends the guest process when the tie is gone, which is when
//! the kernel's side lets go of the process or is itself no more.

#[cfg(windows)]
#[path = "tie.mingw.rs"]
pub(crate) mod host;
#[cfg(target_os = "macos")]
#[path = "tie.macos.rs"]
pub(crate) mod host;

#[cfg(target_os = "macos")]
use crate::child::Child;
#[cfg(target_os = "macos")]
pub(crate) use host::follow_parent;
use std::io::Result;

/// What keeps a process this one started alive. When it is dropped, or this process ends in
/// any way, the host ends that process.
pub struct Tie(#[allow(dead_code)] pub(crate) host::Tie);

impl Tie {
    /// A tie for a process that is about to be started ([`crate::child`]).
    #[cfg(windows)]
    pub(crate) fn new() -> Result<Self> {
        host::Tie::new().map(Self)
    }

    /// Ties `child` to this process.
    #[cfg(target_os = "macos")]
    pub fn of(child: &Child) -> Result<Self> {
        host::Tie::of(child).map(Self)
    }
}
