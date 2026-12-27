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
//! The threads that work for the guest as a whole do so in moments, with others waiting for each: those
//! of the kernel's process, and in each guest process the two that act for it ([`crate::errands`]).
//! They have a short slice ([`SHORT`]), and those two the level of the kernel's process, whatever that
//! of the guest process is: were they behind the user's other programs with it, the kernel would wait
//! there with them.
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
/// A thread that this one makes begins with nothing of what puts this one before others
/// (`SCHED_FLAG_RESET_ON_FORK`).
const MAKES_USUAL: u64 = 0x01;
/// All of a processor's speed, which is no bound.
const WHOLE_SPEED: u32 = 1024;
/// The speed that processors which save power reach by themselves.
const SAVING_SPEED: u32 = 256;

/// How long a thread is to run at a time that never needs longer, in nanoseconds: the shortest the
/// host's kernel takes. It gives the thread no more of a processor than any other has, and has it run
/// sooner: a thread that is woken is not kept waiting until another's slice, which is longer, is over
/// (Linux 6.12 and later; one before has a single length for all).
const SHORT: u64 = 100_000;
/// As long as any thread's.
const USUAL: u64 = 0;

/// Gives the process `pid`, which the caller has not reaped, what `level` stands for.
pub(crate) fn give(pid: libc::pid_t, level: Level) -> Result<()> {
    give_all(pid, level, USUAL)
}

/// Gives one thread of a process that the caller has not reaped `level`.
pub(crate) fn give_thread(thread: libc::pid_t, level: Level) -> Result<()> {
    let (nice, speed) = wanted(level, least_nice());
    thread_as(thread, nice, speed, USUAL, 0)
}

/// [`give_thread`] for one that works for the kernel's process, whose `level` it is.
pub(crate) fn give_worker(thread: libc::pid_t, level: Level) -> Result<()> {
    let (nice, speed) = wanted(level, least_nice());
    // The host lets nobody take that back who may not put a program before the others.
    thread_as(thread, nice, speed, SHORT, MAKES_USUAL)
}

/// Has each thread that the calling one makes from now on begin without what that has before others, a
/// short slice and a nice value below 0. The kernel's process gives it the level of its process later,
/// once it knows of it.
pub(crate) fn makes_usual_threads() -> Result<()> {
    const RESET_ON_FORK: libc::c_int = 0x4000_0000;
    // The rest of the thread's own stays.
    let usual = libc::sched_param { sched_priority: 0 };
    let how = libc::SCHED_OTHER | RESET_ON_FORK;
    // SAFETY: the structure lives for the call, which is about the calling thread.
    match unsafe { libc::syscall(libc::SYS_sched_setscheduler, 0, how, &usual) } {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

fn give_all(pid: libc::pid_t, level: Level, slice: u64) -> Result<()> {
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
            match thread_as(thread, nice, speed, slice, 0) {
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

/// Gives the process that calls it, the kernel's, what `level` stands for. The threads it makes from
/// then on have it too, and so do the processes it starts, until they are given their own.
pub(crate) fn own(level: Level) -> Result<()> {
    give_all(std::process::id() as libc::pid_t, level, SHORT)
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

fn thread_as(
    thread: libc::pid_t,
    nice: Option<i32>,
    speed: u32,
    slice: u64,
    flags: u64,
) -> Result<()> {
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
    let mut attributes = SchedAttr {
        size: size_of::<SchedAttr>() as u32,
        policy: libc::SCHED_OTHER as u32,
        flags: UTIL_CLAMP_MAX | flags,
        nice,
        priority: 0,
        runtime: slice,
        deadline: 0,
        period: 0,
        util_min: 0,
        util_max: speed,
    };
    match set(thread, &attributes) {
        Err(why)
            if matches!(
                why.raw_os_error(),
                Some(libc::EOPNOTSUPP | libc::EINVAL | libc::E2BIG)
            ) => {}
        other => return other,
    }
    // A kernel built without uclamp, or before there was one, has the rest alone.
    attributes.flags = flags;
    attributes.size = std::mem::offset_of!(SchedAttr, util_min) as u32;
    set(thread, &attributes)
}

fn set(thread: libc::pid_t, attributes: &SchedAttr) -> Result<()> {
    // SAFETY: the structure is at least as long as it says and outlives the call.
    match unsafe { libc::syscall(libc::SYS_sched_setattr, thread, attributes, 0) } {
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

    /// How long the thread runs at a time.
    fn slice(thread: libc::pid_t) -> u64 {
        // SAFETY: the structure is plain data, for which zero is a value; the call writes at most it.
        unsafe {
            let mut has: SchedAttr = std::mem::zeroed();
            let len = size_of::<SchedAttr>() as u32;
            let got = libc::syscall(libc::SYS_sched_getattr, thread, &mut has, len, 0);
            assert_eq!(got, 0, "{}", Error::last_os_error());
            has.runtime
        }
    }

    /// Set for this program where it runs one test alone.
    const ALONE: &str = "DSX_TEST_ALONE";

    /// A thread that works for the kernel makes one of the guest's, which has nothing of its maker's: also
    /// before anybody gave it the level of its process.
    ///
    /// It runs in a process of its own: other tests here have their process work as the kernel's, which
    /// gives each of its threads the short slice ([`own`]), and those they make after that.
    #[test]
    fn nfr1_a_thread_that_works_for_the_kernel_keeps_its_short_slice_and_a_guests_has_none() {
        if std::env::var_os(ALONE).is_none() {
            let name = concat!(
                module_path!(),
                "::nfr1_a_thread_that_works_for_the_kernel_keeps_its_short_slice_and_a_guests_has_none"
            );
            // The harness names a test without its crate.
            let name = name.split_once("::").unwrap().1;
            let ran = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--exact", "--nocapture", "--test-threads=1"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&ran.stdout);
            let failed = String::from_utf8_lossy(&ran.stderr);
            println!("{said}");
            assert!(ran.status.success(), "{}: {said}{failed}", ran.status);
            assert!(said.contains("1 passed"), "it did not run: {said}");
            return;
        }
        // SAFETY: plain calls about the calling thread.
        let this = || unsafe { libc::syscall(libc::SYS_gettid) } as libc::pid_t;
        // SAFETY: as above.
        let nice = |thread| unsafe { libc::getpriority(libc::PRIO_PROCESS, thread as libc::id_t) };
        // Whoever started this one may have a slice of its own.
        give_thread(this(), Level::Usual).unwrap();
        let begun = (slice(this()), nice(this()));
        let maker = std::thread::spawn(move || {
            makes_usual_threads().unwrap();
            let worker = |level| {
                give_worker(this(), level).unwrap();
                slice(this())
            };
            let short = [worker(Level::Usual), worker(Level::Raised)];
            let made = std::thread::spawn(move || {
                let begins = (slice(this()), nice(this()));
                give_thread(this(), Level::Low).unwrap();
                (begins, slice(this()))
            });
            let (begins, guests) = made.join().unwrap();
            (short, begins, guests)
        });
        let (short, begins, guests) = maker.join().unwrap();
        println!("a slice was {begun:?}, a worker's {short:?} ns, a guest thread's {begins:?}");
        assert_eq!(begins, (begun.0, begun.1.max(0)));
        assert_eq!(guests, begun.0);
        if short[0] == begun.0 {
            println!("this host's kernel has one length for all (before Linux 6.12)");
            return;
        }
        assert_eq!(short, [SHORT; 2]);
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
