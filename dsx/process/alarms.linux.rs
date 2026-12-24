//! When a process of the host ran on processors for as long as somebody waits for.
//!
//! The host's kernel counts what each process runs, and has a timer on that clock: it runs out
//! while the process runs, says so with a signal to one thread of this process, and costs nothing
//! while the process waits. The thread is the one that hears the bells of the guest's processes
//! ([`dsx_kernel::links::hear`]). It alone takes the signal, as something to read like the bells
//! and never as an interruption, so no other thread hears of it. Nothing of this is made before the
//! first alarm is asked for.

use dsx_kernel::links::{hear, Hearing};
use std::collections::BTreeMap;
use std::io::{Error, Result};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock};

/// The signal of the timers: this many real-time signals past the first one the C library leaves to
/// programs. The kernel's own interrupts take the second, and a guest's process another
/// ([`dsx_syscall::trap::kick_signal`]).
const FROM_RTMIN: i32 = 5;

/// What runs when an alarm rings.
type Rings = Arc<dyn Fn() + Send + Sync>;

/// The alarms there are, by the number their timers' signals carry. A signal of a timer that is
/// gone names none.
#[derive(Default)]
struct Known {
    last: usize,
    rings: BTreeMap<usize, Rings>,
}

static KNOWN: Mutex<Known> = Mutex::new(Known {
    last: 0,
    rings: BTreeMap::new(),
});

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(|held| held.into_inner())
}

fn checked(value: libc::c_int) -> Result<libc::c_int> {
    if value < 0 {
        return Err(Error::last_os_error());
    }
    Ok(value)
}

/// The host's clock of what process `pid` runs: the number `clock_getcpuclockid` gives.
fn clock_of(pid: libc::pid_t) -> libc::clockid_t {
    const WHOLE_PROCESS_RUN_TIME: libc::clockid_t = 2;
    (!pid << 3) | WHOLE_PROCESS_RUN_TIME
}

/// The nanoseconds all threads of process `pid` ran together until now.
pub(crate) fn ran(pid: libc::pid_t) -> Result<u64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is this frame's.
    checked(unsafe { libc::clock_gettime(clock_of(pid), &mut now) })?;
    Ok(now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64)
}

/// The nanoseconds thread `thread` of process `pid` ran until now. Only a thread of the process itself
/// is told this to the moment, so it is as of the host's last tick for one that runs.
pub(crate) fn thread_ran(pid: libc::pid_t, thread: u32) -> Result<u64> {
    let first = |text: String| text.split_ascii_whitespace().next()?.parse::<u64>().ok();
    let ran = std::fs::read_to_string(format!("/proc/{pid}/task/{thread}/schedstat"));
    match ran.ok().and_then(first) {
        Some(ran) if ran != 0 => Ok(ran),
        // A host's kernel built without this file, or that keeps nothing in it.
        _ => thread_ticks(&std::fs::read_to_string(format!(
            "/proc/{pid}/task/{thread}/stat"
        ))?)
        .ok_or_else(|| Error::from_raw_os_error(libc::ENODATA)),
    }
}

/// The nanoseconds a thread ran, from the line `stat` that `/proc` has of it, which counts in
/// hundredths of a second.
fn thread_ticks(stat: &str) -> Option<u64> {
    // The program's name is between brackets, and may have any character. The state follows it.
    let (_, after) = stat.rsplit_once(')')?;
    let mut fields = after.split_ascii_whitespace().skip(11);
    let mut ticks = || fields.next()?.parse::<u64>().ok();
    let ran = ticks()?.checked_add(ticks()?)?;
    // SAFETY: a plain question.
    let second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
    ran.checked_mul(1_000_000_000)?.checked_div(second)
}

/// Has the thread that hears the timers' signals be there. For a caller that holds something the
/// thread may wait for, before it takes that: [`Alarm::new`] waits for the thread the first time.
pub(crate) fn ready() -> Result<()> {
    hearer().map(drop)
}

/// The thread that hears the timers' signals, once it does. The error's number when it cannot.
fn hearer() -> Result<libc::pid_t> {
    static HEARER: OnceLock<std::result::Result<(libc::pid_t, Hearing), i32>> = OnceLock::new();
    match HEARER.get_or_init(|| begin().map_err(|why| why.raw_os_error().unwrap_or(libc::EIO))) {
        Ok((thread, _)) => Ok(*thread),
        Err(why) => Err(Error::from_raw_os_error(*why)),
    }
}

fn begin() -> Result<(libc::pid_t, Hearing)> {
    // Ready from the start: what is heard of it runs on the thread at once.
    // SAFETY: plain values; the result is a new descriptor of this process's.
    let ready = checked(unsafe { libc::eventfd(1, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })?;
    // SAFETY: made just now, and this function's own.
    let ready = unsafe { OwnedFd::from_raw_fd(ready) };
    let (tell, told) = mpsc::channel();
    let first = hear(ready, move |_| {
        let _ = tell.send(on_the_thread());
        false
    })?;
    let (thread, signals) = told.recv().map_err(Error::other)??;
    drop(first);
    let hearing = hear(signals, |fd| {
        while let Some(alarm) = next(fd) {
            let rings = known().rings.get(&alarm).cloned();
            if let Some(rings) = rings {
                rings();
            }
        }
        true
    })?;
    Ok((thread, hearing))
}

/// Has the calling thread keep the signal from interrupting it, and gives the thread and what the
/// signal is read from. Only that thread reads what is sent to it.
fn on_the_thread() -> Result<(libc::pid_t, OwnedFd)> {
    // SAFETY: the set is this frame's, and filled before it is used. The mask is this thread's.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGRTMIN() + FROM_RTMIN);
        match libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) {
            0 => {}
            why => return Err(Error::from_raw_os_error(why)),
        }
        let signals = checked(libc::signalfd(
            -1,
            &set,
            libc::SFD_CLOEXEC | libc::SFD_NONBLOCK,
        ))?;
        Ok((libc::gettid(), OwnedFd::from_raw_fd(signals)))
    }
}

/// The alarm whose signal waits at `fd`, if one does.
fn next(fd: RawFd) -> Option<usize> {
    const LEN: usize = size_of::<libc::signalfd_siginfo>();
    // SAFETY: plain words, all of which may be zero.
    let mut signal: libc::signalfd_siginfo = unsafe { std::mem::zeroed() };
    // SAFETY: as many bytes of this frame's as said.
    let read = unsafe { libc::read(fd, std::ptr::from_mut(&mut signal).cast(), LEN) };
    (read == LEN as isize).then_some(signal.ssi_ptr as usize)
}

/// A timer on what one process runs. Dropped, it rings no more.
pub(crate) struct Alarm {
    timer: libc::timer_t,
    number: usize,
}

// SAFETY: the timer is a number of the host's kernel's for this process, whichever thread names it.
unsafe impl Send for Alarm {}

impl Alarm {
    /// An alarm on what process `pid`, which nobody waited for the end of, runs. `rings` runs each
    /// time it rings, on the thread that hears the guest's processes.
    pub(crate) fn new(pid: libc::pid_t, rings: Rings) -> Result<Self> {
        let thread = hearer()?;
        let number = {
            let mut known = known();
            known.last += 1;
            let number = known.last;
            known.rings.insert(number, rings);
            number
        };
        // SAFETY: a zeroed one is valid, and the fields that count are set below.
        let mut event: libc::sigevent = unsafe { std::mem::zeroed() };
        event.sigev_notify = libc::SIGEV_THREAD_ID;
        event.sigev_notify_thread_id = thread;
        event.sigev_signo = libc::SIGRTMIN() + FROM_RTMIN;
        event.sigev_value.sival_ptr = std::ptr::without_provenance_mut(number);
        let mut timer: libc::timer_t = std::ptr::null_mut();
        // SAFETY: both are this frame's.
        let made = unsafe { libc::timer_create(clock_of(pid), &mut event, &mut timer) };
        if let Err(why) = checked(made) {
            known().rings.remove(&number);
            return Err(why);
        }
        Ok(Self { timer, number })
    }

    /// Has the alarm ring once the process ran for `at` nanoseconds ([`ran`]), at once if it did,
    /// and not when it was to ring before.
    pub(crate) fn set(&self, at: u64) -> Result<()> {
        let zero = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let when = libc::itimerspec {
            it_interval: zero,
            it_value: libc::timespec {
                tv_sec: (at / 1_000_000_000) as libc::time_t,
                tv_nsec: (at % 1_000_000_000) as libc::c_long,
            },
        };
        // SAFETY: the timer is this value's own, and `when` this frame's.
        checked(unsafe {
            libc::timer_settime(self.timer, libc::TIMER_ABSTIME, &when, std::ptr::null_mut())
        })?;
        Ok(())
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        // SAFETY: the timer is this value's own, and nobody names it after.
        unsafe { libc::timer_delete(self.timer) };
        known().rings.remove(&self.number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};
    use std::time::Duration;

    /// A process that does what `script` says, ended with the test.
    struct Other(Child);

    impl Other {
        fn new(script: &str) -> Self {
            Self(Command::new("sh").args(["-c", script]).spawn().unwrap())
        }

        fn pid(&self) -> libc::pid_t {
            self.0.id() as libc::pid_t
        }

        /// An alarm on it, and what hears it ring.
        fn alarm(&self) -> (Alarm, mpsc::Receiver<()>) {
            let (tell, told) = mpsc::channel();
            let rings = Arc::new(move || {
                let _ = tell.send(());
            });
            (Alarm::new(self.pid(), rings).unwrap(), told)
        }
    }

    impl Drop for Other {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn fr48_an_alarm_rings_once_a_process_that_only_computes_ran_for_that_long() {
        let other = Other::new("while :; do :; done");
        let (alarm, told) = other.alarm();
        for _ in 0..3 {
            let at = ran(other.pid()).unwrap() + 50_000_000;
            alarm.set(at).unwrap();
            told.recv_timeout(Duration::from_secs(20)).unwrap();
            assert!(ran(other.pid()).unwrap() >= at, "it rang too soon");
        }
        // Once each time.
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn fr48_an_alarm_on_a_process_that_waits_does_not_ring() {
        let other = Other::new("exec sleep 60");
        let (alarm, told) = other.alarm();
        // Past what the start of the program takes.
        alarm.set(20_000_000_000).unwrap();
        assert!(told.recv_timeout(Duration::from_millis(500)).is_err());
        // A moment that is over rings at once, and one that is gone never.
        alarm.set(1).unwrap();
        told.recv_timeout(Duration::from_secs(20)).unwrap();
        drop(alarm);
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err());
    }

    /// Another thread's time is read where the host keeps it, or in ticks where it keeps no more.
    #[test]
    fn fr48_the_time_a_thread_ran_is_read_from_outside() {
        let stat = "17 (a) b (c) R 1 1 1 0 -1 0 0 0 0 0 250 50 9 9 20 0 1 0";
        // Linux counts in hundredths of a second here on every processor.
        assert_eq!(thread_ticks(stat), Some(3_000_000_000));
        assert_eq!(thread_ticks("17 (a) R 1 1"), None);
        let (tell, told) = mpsc::channel();
        let (stop, stopped) = mpsc::channel::<()>();
        let other = std::thread::spawn(move || {
            // SAFETY: a plain question.
            tell.send(unsafe { libc::gettid() }).unwrap();
            while stopped.try_recv() == Err(mpsc::TryRecvError::Empty) {
                std::hint::spin_loop();
            }
        });
        let thread = told.recv().unwrap() as u32;
        // SAFETY: a plain question.
        let process = unsafe { libc::getpid() };
        let began = std::time::Instant::now();
        while thread_ran(process, thread).unwrap() < 40_000_000 {
            assert!(began.elapsed() < std::time::Duration::from_secs(30));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(stop);
        other.join().unwrap();
    }
}
