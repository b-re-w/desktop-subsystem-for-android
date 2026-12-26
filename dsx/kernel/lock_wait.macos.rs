//! Has macOS run another process of the same user.
//!
//! The process may be stopped (`SIGSTOP`), and it is in the background where the kernel put it there
//! (`PRIO_DARWIN_BG`), which on a busy computer is behind all others. Both are the process's here: the
//! host gives a say in a single thread of another process only to who has that process's task port,
//! which it hands to no program without an entitlement. For the same reason nobody else can undo what
//! such a program did, as a debugger does (`task_suspend`): that process ends when it is waited for too
//! long.

use std::collections::BTreeMap;
use std::io::{Error, Result};
use std::sync::{Mutex, MutexGuard};

/// The state of a stopped process (`SSTOP` of `<sys/proc.h>`).
const STOPPED: u32 = 4;
/// A process that another one put in the background (`PROC_FLAG_EXT_DARWINBG`, which only the
/// host's private header names).
const BEHIND: u32 = 0x10000;

/// What is owed to a process that runs for somebody, when nobody waits for it any more.
#[derive(Default)]
struct Owed {
    /// How many wait for it: threads of one process may hold locks of several.
    drivers: usize,
    stop: bool,
    behind: bool,
}

static OWED: Mutex<BTreeMap<libc::pid_t, Owed>> = Mutex::new(BTreeMap::new());

fn owed() -> MutexGuard<'static, BTreeMap<libc::pid_t, Owed>> {
    OWED.lock().unwrap_or_else(|held| held.into_inner())
}

/// Puts `process`, 0 for the calling one, in the background or takes it out. One that somebody waits
/// for goes there when nobody does any more.
pub(super) fn put_behind(process: libc::pid_t, behind: bool) -> Result<()> {
    match owed().get_mut(&process) {
        Some(owed) => {
            owed.behind = behind;
            Ok(())
        }
        None => put(process, behind),
    }
}

fn put(process: libc::pid_t, behind: bool) -> Result<()> {
    let to = if behind { libc::PRIO_DARWIN_BG } else { 0 };
    // SAFETY: a plain call.
    match unsafe { libc::setpriority(libc::PRIO_DARWIN_PROCESS, process as libc::id_t, to) } {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

/// Whether the process is stopped, and whether it is in the background. `None` when there is none.
fn state(process: libc::pid_t) -> Option<(bool, bool)> {
    // SAFETY: zeros are a valid record, which the call fills.
    let mut about: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let len = std::mem::size_of_val(&about) as libc::c_int;
    let room = std::ptr::from_mut(&mut about).cast();
    // SAFETY: the record is this frame's own and as long as `len` says.
    let filled = unsafe { libc::proc_pidinfo(process, libc::PROC_PIDTBSDINFO, 0, room, len) };
    (filled == len).then_some((about.pbi_status == STOPPED, about.pbi_flags & BEHIND != 0))
}

/// A process that runs until this is dropped. Then it is stopped and in the background as it was.
pub(super) struct Driven(libc::pid_t);

impl Driven {
    /// The host needs no thread: its process runs whole.
    pub(super) fn new(process: u32, _thread: u32) -> Option<Driven> {
        let process = process as libc::pid_t;
        // 0 and what is below it are several processes for `kill`.
        if process <= 0 {
            return None;
        }
        owed().entry(process).or_default().drivers += 1;
        Some(Driven(process))
    }

    /// Whether the process is stopped or in the background.
    pub(super) fn is_held_back(&self) -> bool {
        state(self.0).is_some_and(|(stopped, behind)| stopped || behind)
    }

    /// The process runs, whatever was done to it since the last time.
    pub(super) fn run(&mut self) {
        let mut owed = owed();
        let (Some(owed), Some((stopped, behind))) = (owed.get_mut(&self.0), state(self.0)) else {
            return;
        };
        if behind && put(self.0, false).is_ok() {
            owed.behind = true;
        }
        // SAFETY: a plain call; the process is a child that nobody waited for yet.
        if stopped && unsafe { libc::kill(self.0, libc::SIGCONT) } == 0 {
            owed.stop = true;
        }
    }
}

impl Drop for Driven {
    fn drop(&mut self) {
        let mut all = owed();
        let Some(owed) = all.get_mut(&self.0) else {
            return;
        };
        owed.drivers -= 1;
        if owed.drivers != 0 {
            return;
        }
        let (stop, behind) = (owed.stop, owed.behind);
        all.remove(&self.0);
        if behind {
            let _ = put(self.0, true);
        }
        if stop {
            // SAFETY: as in `run`.
            unsafe { libc::kill(self.0, libc::SIGSTOP) };
        }
    }
}

#[cfg(test)]
pub(super) use testing::{
    ahead, put_all_behind, put_beside_others, suspend, suspended, this_thread,
};

#[cfg(test)]
mod testing {
    use super::*;

    pub(in super::super) fn this_thread() -> u32 {
        0
    }

    pub(in super::super) fn suspend(process: u32, _thread: u32) {
        // SAFETY: a plain call for a child of the test's.
        assert_eq!(
            unsafe { libc::kill(process as libc::pid_t, libc::SIGSTOP) },
            0
        );
        // The signal is taken when the process gets to it.
        while !suspended(process, 0) {
            std::thread::yield_now();
        }
    }

    pub(in super::super) fn suspended(process: u32, _thread: u32) -> bool {
        state(process as libc::pid_t).unwrap().0
    }

    pub(in super::super) fn ahead(process: u32, _thread: u32) -> bool {
        !state(process as libc::pid_t).unwrap().1
    }

    pub(in super::super) fn put_all_behind(process: u32) {
        put_behind(process as libc::pid_t, true).unwrap();
    }

    pub(in super::super) fn put_beside_others(process: u32) {
        put_behind(process as libc::pid_t, false).unwrap();
    }
}
