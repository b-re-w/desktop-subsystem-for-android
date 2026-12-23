//! The time the computer was awake, for what a guest has a time to do: while the computer
//! sleeps, the guest does nothing.
//!
//! Each host's own clock is read by name. There is nothing to set up, so no program can leave it
//! out: a clock that runs on through the computer's sleep would end a guest by force that had no
//! time at all.

use std::time::Duration;

#[cfg_attr(windows, path = "awake.mingw.rs")]
#[cfg_attr(unix, path = "awake.posix.rs")]
mod host;

/// The time on a clock that stands still while the computer sleeps. It says nothing but how
/// long after another such time it is.
pub fn now() -> Duration {
    host::awake_time()
}
