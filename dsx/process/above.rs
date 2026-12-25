//! A process of the host's that others are made children of, so that the host's own list of
//! processes shows them together. It is none of theirs otherwise: each runs with the rights that
//! whoever starts it gives it, and says to whom it belongs by its own means.

#[cfg(windows)]
#[path = "above.mingw.rs"]
pub(crate) mod host;
#[cfg(not(windows))]
#[path = "above.posix.rs"]
pub(crate) mod host;

use std::io::Result;
#[cfg(windows)]
use std::path::Path;

/// Such a process, for as long as it runs.
pub struct Above(pub(crate) host::Above);

impl Above {
    /// The process that the host knows by `id`. Whoever gives the number sees to it that the
    /// process is there until this returns.
    pub fn open(id: u32) -> Result<Self> {
        host::Above::open(id).map(Self)
    }

    /// Whether the process that the host knows by `id` was started as a child of this one.
    pub fn is_above(&self, id: u32) -> Result<bool> {
        self.0.is_above(id)
    }

    /// Starts `program` with `arguments` as a child of this one, for a window of the user's. It is
    /// this process's in everything else: it has its user, its rights, its session and its desktop,
    /// and nothing of the one above.
    #[cfg(windows)]
    pub fn start(&self, program: &Path, arguments: &[&str]) -> Result<crate::child::Child> {
        self.0.start(program, arguments)
    }

    /// Whether it has not ended.
    pub fn runs(&self) -> bool {
        self.0.runs()
    }
}

impl std::fmt::Debug for Above {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Above({})", self.0.id())
    }
}
