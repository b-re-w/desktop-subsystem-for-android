//! Whether this computer lets a program run a guest's code, asked by the service that would
//! start the kernel, before it does.
//!
//! The kernel's program and the program of a guest process are linked to the host's interface
//! for this, and do not even start where the host does not have it. So the service asks by
//! itself, and can name what is off instead of a program that ended.
#[cfg_attr(windows, path = "hypervisor.mingw.rs")]
#[cfg_attr(target_os = "macos", path = "hypervisor.macos.rs")]
#[cfg_attr(target_os = "linux", path = "hypervisor.linux.rs")]
mod host;

use std::fmt;

/// Why no guest's code can run here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unusable {
    /// No hypervisor runs on this computer.
    NotRunning,
    /// One runs, and the host does not let programs use it.
    NotForPrograms,
    /// The host lets programs use it, but its version lacks what a guest's code needs.
    HostTooOld,
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Unusable::NotRunning => "the hypervisor is not running on this computer",
            Unusable::NotForPrograms => "this computer does not let programs use its hypervisor",
            Unusable::HostTooOld => {
                "this version of the system does not give a program each call of a guest's code; \
                 an update of the system may"
            }
        })
    }
}

/// Whether a guest's code can run on this computer now. It starts nothing, and is cheap enough
/// for each start.
pub fn usable() -> Result<(), Unusable> {
    host::usable()
}
