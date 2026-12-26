//! How a setup program that updates a subsystem ended.

#[cfg(windows)]
#[path = "setup.mingw.rs"]
pub mod host;

/// What setup's exit code says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupOutcome {
    /// The new version is installed.
    Installed,
    /// The new version is installed, and the computer should restart to finish (to remove
    /// files that were in use). The update worked; the restart only tidies up.
    InstalledRestartPending,
    /// Setup failed and the version before it stays.
    Failed,
}
