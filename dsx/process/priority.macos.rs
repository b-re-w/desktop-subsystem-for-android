//! Priorities on macOS: a process is in the background, where the host runs it behind the others and
//! on the processors that save power, or it is not (`PRIO_DARWIN_BG`).
//!
//! The host has one such step and tells no two processes in it apart, lets no program without an
//! administrator's rights before the user's others, and gives no program a say in whose memory it
//! takes back first: it takes what was not used for longest. So [`Level::Raised`] is as
//! [`Level::Usual`] here, and [`Level::Lowest`] as [`Level::Low`].

use super::Level;
use std::io::{Error, Result};

/// Gives the process `pid`, which the caller has not reaped, what `level` stands for.
pub(crate) fn give(pid: libc::pid_t, level: Level) -> Result<()> {
    let background = match level {
        Level::Raised | Level::Usual => 0,
        Level::Low | Level::Lowest => libc::PRIO_DARWIN_BG,
    };
    // SAFETY: a plain call.
    match unsafe { libc::setpriority(libc::PRIO_DARWIN_PROCESS, pid as libc::id_t, background) } {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

/// [`give`] for the process that calls it.
pub(crate) fn own(level: Level) -> Result<()> {
    // The host's number for the process that calls.
    give(0, level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr44_a_process_of_the_host_goes_behind_the_others_and_comes_back() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        // SAFETY: a plain call.
        let background =
            || unsafe { libc::getpriority(libc::PRIO_DARWIN_PROCESS, pid as libc::id_t) };
        let mut seen = vec![background()];
        for level in [Level::Low, Level::Lowest, Level::Usual, Level::Raised] {
            give(pid, level).unwrap();
            seen.push(background());
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(seen, [0, 1, 1, 0, 0]);
    }
}
