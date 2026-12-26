//! Priorities on Linux: the nice value of each thread of a process, and the most of a processor's
//! speed the scheduler asks for them (`uclamp`).
//!
//! The host gives a program no say in whose memory it takes back first but by control groups, which
//! are not the container's to make: it takes what was not used for longest, which is that of a
//! process that is only kept.
//!
//! A program without rights of its own may always make itself nicer and never go back, unless
//! whoever started it says how far it may (`RLIMIT_NICE`). Where nobody did, the nice values stay
//! as they are: a process that was behind the others once would never come before them again.
//!
//! A guest whose kernel runs in its apps' own processes (`compartment-on-linux`) gives an app's level
//! to a control group of the app's own instead (`group.linux.rs`): such an app may hold a lock of
//! that kernel's, and has to come forward again until it let go.

use super::Level;
use std::io::{Error, Result};

/// The kernel's `struct sched_attr`, as of Linux 5.3.
#[repr(C)]
struct SchedAttr {
    size: u32,
    policy: u32,
    flags: u64,
    nice: i32,
    priority: u32,
    runtime: u64,
    deadline: u64,
    period: u64,
    util_min: u32,
    util_max: u32,
}

const UTIL_CLAMP_MAX: u64 = 0x40;
/// All of a processor's speed, which is no bound.
const WHOLE_SPEED: u32 = 1024;
/// The speed that processors which save power reach by themselves.
const SAVING_SPEED: u32 = 256;

/// Gives the process `pid`, which the caller has not reaped, what `level` stands for.
pub(crate) fn give(pid: libc::pid_t, level: Level) -> Result<()> {
    let (nice, speed) = wanted(level, least_nice());
    let mut told: Vec<libc::pid_t> = Vec::new();
    // A thread begins with what the one that made it has, so none is missed once a look finds no
    // new one.
    loop {
        let before = told.len();
        for thread in std::fs::read_dir(format!("/proc/{pid}/task"))? {
            let name = thread?.file_name();
            let Some(thread) = name.to_str().and_then(|name| name.parse().ok()) else {
                continue;
            };
            if told.contains(&thread) {
                continue;
            }
            told.push(thread);
            match thread_as(thread, nice, speed) {
                // It ended meanwhile.
                Err(why) if why.raw_os_error() == Some(libc::ESRCH) => {}
                other => other?,
            }
        }
        if told.len() == before {
            return Ok(());
        }
    }
}

/// [`give`] for the process that calls it.
pub(crate) fn own(level: Level) -> Result<()> {
    give(std::process::id() as libc::pid_t, level)
}

/// The nice value for `level`, if there is one to set where a process may go down to `least`, and
/// the most of a processor's speed.
fn wanted(level: Level, least: i32) -> (Option<i32>, u32) {
    let (nice, speed) = values(level);
    ((least <= 0).then_some(nice.max(least)), speed)
}

/// The nice value of `level` where a process may have any, and the most of a processor's speed.
pub(crate) fn values(level: Level) -> (i32, u32) {
    let nice = match level {
        Level::Raised => -5,
        Level::Usual => 0,
        Level::Low => 10,
        Level::Lowest => 19,
    };
    let speed = match level.saves_power() {
        false => WHOLE_SPEED,
        true => SAVING_SPEED,
    };
    (nice, speed)
}

/// The lowest nice value the host lets this process, and those it starts, go to.
fn least_nice() -> i32 {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: the call fills the structure given.
    match unsafe { libc::getrlimit(libc::RLIMIT_NICE, &mut limit) } {
        0 => 20 - limit.rlim_cur.min(40) as i32,
        _ => 20,
    }
}

fn thread_as(thread: libc::pid_t, nice: Option<i32>, speed: u32) -> Result<()> {
    // SAFETY: plain calls; `errno` is this thread's.
    let nice = match nice {
        Some(nice) => nice,
        None => unsafe {
            *libc::__errno_location() = 0;
            let now = libc::getpriority(libc::PRIO_PROCESS, thread as libc::id_t);
            if now == -1 && *libc::__errno_location() != 0 {
                return Err(Error::last_os_error());
            }
            now
        },
    };
    let attributes = SchedAttr {
        size: size_of::<SchedAttr>() as u32,
        policy: libc::SCHED_OTHER as u32,
        flags: UTIL_CLAMP_MAX,
        nice,
        priority: 0,
        runtime: 0,
        deadline: 0,
        period: 0,
        util_min: 0,
        util_max: speed,
    };
    // SAFETY: the structure is as long as it says and outlives the call.
    if unsafe { libc::syscall(libc::SYS_sched_setattr, thread, &attributes, 0) } == 0 {
        return Ok(());
    }
    let why = Error::last_os_error();
    match why.raw_os_error() {
        // A kernel built without uclamp, which has the nice values alone.
        Some(libc::EOPNOTSUPP | libc::EINVAL | libc::E2BIG) => {}
        _ => return Err(why),
    }
    // SAFETY: a plain call.
    match unsafe { libc::setpriority(libc::PRIO_PROCESS, thread as libc::id_t, nice) } {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr44_a_process_is_never_put_where_it_cannot_come_back_from() {
        // A host that lets it go to -5 has every level.
        assert_eq!(wanted(Level::Raised, -5), (Some(-5), WHOLE_SPEED));
        assert_eq!(wanted(Level::Usual, -5), (Some(0), WHOLE_SPEED));
        assert_eq!(wanted(Level::Lowest, -5), (Some(19), SAVING_SPEED));
        // One that lets it go to 0 has no level before the user's other programs.
        assert_eq!(wanted(Level::Raised, 0), (Some(0), WHOLE_SPEED));
        // One that lets it go nowhere keeps the nice values, and the speed follows alone.
        assert_eq!(wanted(Level::Low, 20), (None, SAVING_SPEED));
        assert_eq!(wanted(Level::Usual, 20), (None, WHOLE_SPEED));
    }

    #[test]
    fn fr44_every_thread_of_a_process_of_the_host_has_the_levels_values() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        // SAFETY: a plain call.
        let nice = || unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as libc::id_t) };
        let begun = nice();
        give(pid, Level::Lowest).unwrap();
        let kept = nice();
        give(pid, Level::Usual).unwrap();
        let after = nice();
        child.kill().unwrap();
        child.wait().unwrap();
        if least_nice() <= 0 {
            assert_eq!((kept, after), (19, 0));
        } else {
            assert_eq!((kept, after), (begun, begun));
        }
    }
}
