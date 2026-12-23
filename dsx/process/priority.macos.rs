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

    /// Whether another process put `pid` in the background, as the host says of that process.
    ///
    /// `getpriority(PRIO_DARWIN_PROCESS, pid)` does not say it: the host answers with the
    /// background of the process that asks, whichever it is asked about
    /// (`get_background_proc` in xnu's `bsd/kern/kern_resource.c`, which reads `current_task()`).
    fn behind(pid: libc::pid_t) -> bool {
        /// `PROC_FLAG_EXT_DARWINBG`, which only the host's private header names.
        const PUT_BEHIND: u32 = 0x10000;
        // SAFETY: zeros are a valid record, which the call fills.
        let mut about: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let len = std::mem::size_of_val(&about) as libc::c_int;
        let room = std::ptr::from_mut(&mut about).cast();
        // SAFETY: the record is this frame's own and as long as `len` says.
        let filled = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, room, len) };
        assert_eq!(filled, len, "{}", Error::last_os_error());
        about.pbi_flags & PUT_BEHIND != 0
    }

    #[test]
    fn fr44_a_process_of_the_host_goes_behind_the_others_and_comes_back() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let mut seen = vec![behind(pid)];
        for level in [Level::Low, Level::Lowest, Level::Usual, Level::Raised] {
            give(pid, level).unwrap();
            seen.push(behind(pid));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(seen, [false, true, true, false, false]);
    }
}
