//! What it takes on a Linux host to hand a call of one thread over to another and to have its answer, by
//! each way the host has. The threads do as a guest's thread and the kernel's processor near it do, and
//! nothing else: the kernel's side sleeps as soon as it answered, since a processor that waits awake while
//! a program runs would take a whole one of the host's.
//!
//! - *a signal and a futex*: how calls are handed over. The filter stops the call with a signal, whose
//!   handler wakes the other side, waits awake for a moment and then sleeps.
//! - *a signal and a call that is told of*: the handler hands over with a call that the host's kernel tells
//!   the other side of (`SECCOMP_RET_USER_NOTIF`), on the same processor where it can (Linux 6.6). The
//!   thread sleeps at once.
//! - *the call itself is told of*: without the signal. No register but the result can be answered.
//!
//! With *and news*, the other side waits for a second descriptor as well, as a processor of the kernel's has
//! to for its interrupts.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use std::io::{Error, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;

const ROUNDS: usize = 2000;
/// How long the asking thread does something of its own between its calls, in nanoseconds.
const BETWEEN: u64 = 5_000;
/// How long the asking side of a futex waits awake, as a channel's does.
const AWAKE: u64 = 20_000;
/// The first argument of the call that the handler hands over with.
const MARK: u64 = 0x4853;
/// What the other side answers.
const ANSWER: u64 = 7;

const TRAPS: u32 = 0x0003_0000;
const TOLD_OF: u32 = 0x7fc0_0000;
const RUNS: u32 = 0x7fff_0000;
const NEW_LISTENER: libc::c_ulong = 1 << 3;
/// `SECCOMP_IOCTL_NOTIF_RECV`, `_SEND` and `_SET_FLAGS`.
const HEAR: libc::c_ulong = 0xc050_2100;
const TELL: libc::c_ulong = 0xc018_2101;
const SET_FLAGS: libc::c_ulong = 0x4008_2104;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    SignalAndFutex,
    SignalAndTold { news: bool, together: bool },
    Told { news: bool, together: bool },
}

const IDLE: u32 = 0;
const ASKED: u32 = 1;
const ANSWERED: u32 = 2;
static STATE: AtomicU32 = AtomicU32::new(IDLE);
static KERNEL_SLEEPS: AtomicU32 = AtomicU32::new(0);
static ASKER_SLEEPS: AtomicU32 = AtomicU32::new(0);
/// Whether the handler hands over by the call that is told of.
static BY_CALL: AtomicBool = AtomicBool::new(false);

fn time_of(clock: libc::clockid_t) -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: room for the answer.
    unsafe { libc::clock_gettime(clock, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

fn clock() -> u64 {
    time_of(libc::CLOCK_MONOTONIC)
}

fn spins_for(long: u64) {
    let since = clock();
    while clock() - since < long {
        std::hint::spin_loop();
    }
}

fn futex(word: &AtomicU32, how: libc::c_int, value: u32) {
    let none = std::ptr::null::<libc::timespec>();
    // SAFETY: the word is there for the whole program, and no time is given.
    unsafe { libc::syscall(libc::SYS_futex, word.as_ptr(), how, value, none) };
}

/// Sleeps on `word` until the state is `wanted`.
fn sleeps(word: &AtomicU32, wanted: u32) {
    loop {
        word.store(1, Ordering::SeqCst);
        if STATE.load(Ordering::SeqCst) == wanted {
            word.store(0, Ordering::SeqCst);
            return;
        }
        futex(word, libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG, 1);
    }
}

fn says(state: u32, sleeper: &AtomicU32) {
    STATE.store(state, Ordering::SeqCst);
    if sleeper.swap(0, Ordering::SeqCst) == 1 {
        futex(sleeper, libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG, 1);
    }
}

fn asks_by_futex() {
    says(ASKED, &KERNEL_SLEEPS);
    let since = clock();
    while STATE.load(Ordering::SeqCst) != ANSWERED {
        if clock() - since >= AWAKE {
            sleeps(&ASKER_SLEEPS, ANSWERED);
            break;
        }
        std::hint::spin_loop();
    }
    STATE.store(IDLE, Ordering::SeqCst);
}

/// The call was stopped before the host did anything of it. What the handler leaves in the result's register is
/// what the call returns.
extern "C" fn stopped(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
    let answer = match BY_CALL.load(Ordering::Relaxed) {
        // SAFETY: a call without arguments, which takes no notice of this one.
        true => unsafe { libc::syscall(libc::SYS_getppid, MARK) as u64 },
        false => {
            asks_by_futex();
            ANSWER
        }
    };
    let context = context.cast::<libc::ucontext_t>();
    // SAFETY: the host's kernel gives the handler its thread's registers, which are taken back from there.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        {
            (*context).uc_mcontext.gregs[libc::REG_RAX as usize] = answer as i64;
        }
        #[cfg(target_arch = "aarch64")]
        {
            (*context).uc_mcontext.regs[0] = answer;
        }
    }
}

/// Has the calling thread's getppid stopped, told of, or told of only as the handler makes it, and gives the
/// listener if there is one.
fn takes_filter(way: Way) -> Option<OwnedFd> {
    let step = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let (marked, plain, flags) = match way {
        Way::SignalAndFutex => (TRAPS, TRAPS, 0),
        Way::SignalAndTold { .. } => (TOLD_OF, TRAPS, NEW_LISTENER),
        Way::Told { .. } => (TOLD_OF, TOLD_OF, NEW_LISTENER),
    };
    let mut steps = [
        // The call's number, and the low half of its first argument.
        step(0x20, 0, 0, 0),
        step(0x15, 1, 0, libc::SYS_getppid as u32),
        step(0x06, 0, 0, RUNS),
        step(0x20, 0, 0, 16),
        step(0x15, 0, 1, MARK as u32),
        step(0x06, 0, 0, marked),
        step(0x06, 0, 0, plain),
    ];
    let program = libc::sock_fprog {
        len: steps.len() as u16,
        filter: steps.as_mut_ptr(),
    };
    // SAFETY: the filter is this thread's alone, and lives for the call.
    let made = unsafe {
        assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
        let mode = libc::SECCOMP_SET_MODE_FILTER;
        libc::syscall(libc::SYS_seccomp, mode, flags, &program)
    };
    assert!(made >= 0, "{}", Error::last_os_error());
    // SAFETY: made just now, and nobody else's.
    (flags != 0).then(|| unsafe { OwnedFd::from_raw_fd(made as RawFd) })
}

fn handles_signal() {
    // SAFETY: all of it is set below, and the handler uses only calls and the statics above.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        let handler: extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) = stopped;
        action.sa_sigaction = handler as usize;
        action.sa_flags = libc::SA_SIGINFO;
        libc::sigfillset(&mut action.sa_mask);
        let none = std::ptr::null_mut();
        assert_eq!(libc::sigaction(libc::SIGSYS, &action, none), 0);
    }
}

/// Answers each call told of at `listener`, after it worked for so long.
fn answers_calls(listener: &OwnedFd, works: u64, news: bool) {
    let ask = |what: libc::c_ulong, words: u64| {
        // SAFETY: each request is given as much room as its number says.
        match unsafe { libc::ioctl(listener.as_raw_fd(), what as _, words) } {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    };
    // SAFETY: a plain call. The descriptor is this frame's.
    let other = unsafe { OwnedFd::from_raw_fd(libc::eventfd(0, libc::EFD_CLOEXEC)) };
    for _ in 0..ROUNDS {
        if news {
            let mut waits = [listener.as_raw_fd(), other.as_raw_fd()].map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
            while waits[0].revents == 0 {
                // SAFETY: the two are this frame's.
                unsafe { libc::poll(waits.as_mut_ptr(), 2, -1) };
            }
        }
        let mut heard = [0u64; 10];
        while let Err(error) = ask(HEAR, heard.as_mut_ptr() as u64) {
            assert_eq!(error.kind(), ErrorKind::Interrupted, "{error}");
        }
        spins_for(works);
        let mut answer = [heard[0], ANSWER, 0];
        ask(TELL, (&raw mut answer) as u64).unwrap();
    }
}

fn answers_by_futex(works: u64) {
    for _ in 0..ROUNDS {
        sleeps(&KERNEL_SLEEPS, ASKED);
        spins_for(works);
        says(ANSWERED, &ASKER_SLEEPS);
    }
}

/// What each call took by the clock, and what both threads were on a processor for in all of them. `None` where
/// the host does not keep the two on one processor.
fn times(way: Way, works: u64) -> Option<(Vec<u64>, u64)> {
    STATE.store(IDLE, Ordering::SeqCst);
    BY_CALL.store(way != Way::SignalAndFutex, Ordering::SeqCst);
    let (gives, given) = mpsc::channel();
    let (starts, started) = mpsc::channel::<()>();
    let asker = std::thread::spawn(move || {
        gives.send(takes_filter(way)).unwrap();
        started.recv().ok()?;
        let own = || time_of(libc::CLOCK_THREAD_CPUTIME_ID);
        let mut used = 0;
        let took = (0..ROUNDS)
            .map(|_| {
                spins_for(BETWEEN);
                let used_before = own();
                let asked = clock();
                // SAFETY: a call without arguments.
                let answer = unsafe { libc::syscall(libc::SYS_getppid, 0) };
                let took = clock() - asked;
                used += own() - used_before;
                assert_eq!(answer as u64, ANSWER);
                took
            })
            .collect::<Vec<u64>>();
        Some((took, used))
    });
    let listener = given.recv().unwrap();
    let news = match way {
        Way::SignalAndFutex => false,
        Way::SignalAndTold { news, together } | Way::Told { news, together } => {
            let listener = listener.as_ref().unwrap().as_raw_fd();
            // SAFETY: the value itself is what is given, and no address.
            if together && unsafe { libc::ioctl(listener, SET_FLAGS as _, 1u64) } != 0 {
                drop(starts);
                asker.join().unwrap();
                return None;
            }
            news
        }
    };
    let kernel = std::thread::spawn(move || {
        starts.send(()).unwrap();
        let before = time_of(libc::CLOCK_THREAD_CPUTIME_ID);
        match &listener {
            Some(listener) => answers_calls(listener, works, news),
            None => answers_by_futex(works),
        }
        time_of(libc::CLOCK_THREAD_CPUTIME_ID) - before
    });
    let (took, used) = asker.join().unwrap()?;
    Some((took, used + kernel.join().unwrap()))
}

/// Runs `then` while as many threads as there are processors do nothing but compute, if `busy`.
fn beside(busy: bool, then: impl FnOnce()) {
    let over = AtomicBool::new(false);
    let threads = match busy {
        true => std::thread::available_parallelism().unwrap().get(),
        false => 0,
    };
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        then();
        over.store(true, Ordering::Relaxed);
    });
}

#[test]
#[ignore = "it measures, and checks nothing"]
fn nfr4_the_ways_to_hand_a_call_over_to_another_thread_are_measured() {
    handles_signal();
    let (news, together) = (true, true);
    let ways = [
        ("a signal and a futex", Way::SignalAndFutex),
        (
            "a signal and a call that is told of",
            Way::SignalAndTold {
                news: false,
                together,
            },
        ),
        (
            "a signal and a call that is told of, and news",
            Way::SignalAndTold { news, together },
        ),
        (
            "a signal and a call that is told of, and news, on any processor",
            Way::SignalAndTold {
                news,
                together: false,
            },
        ),
        (
            "the call itself is told of, and news",
            Way::Told { news, together },
        ),
    ];
    for busy in [false, true] {
        for works in [1_000, 15_000] {
            // Twice, so that what the computer did meanwhile shows as a difference.
            for _ in 0..2 {
                beside(busy, || {
                    for (what, way) in ways {
                        let how = match busy {
                            true => "all processors busy",
                            false => "quiet",
                        };
                        let how = format!("{how}, {} us of work: {what}", works / 1000);
                        let Some((mut took, used)) = times(way, works) else {
                            println!("way: {how}: not on this host");
                            continue;
                        };
                        took.sort_unstable();
                        let mean = took.iter().sum::<u64>() / ROUNDS as u64;
                        println!(
                            "way: {how}: {} median, {} from the ninth tenth on, {mean} mean, {} on a \
                             processor for each",
                            took[ROUNDS / 2],
                            took[ROUNDS * 9 / 10],
                            used / ROUNDS as u64,
                        );
                    }
                });
            }
        }
    }
}

/// A thread whose filter has a listener takes no second one, nor does a thread it starts: a process in a
/// container that hears of its sockets so can have no listener for each of its threads.
#[test]
fn nfr4_a_thread_below_a_listener_can_have_none_of_its_own() {
    let refused = std::thread::spawn(|| {
        let way = Way::Told {
            news: false,
            together: false,
        };
        let _first = takes_filter(way);
        std::thread::spawn(|| {
            let mut runs = libc::sock_filter {
                code: 0x06,
                jt: 0,
                jf: 0,
                k: RUNS,
            };
            let program = libc::sock_fprog {
                len: 1,
                filter: &mut runs,
            };
            let mode = libc::SECCOMP_SET_MODE_FILTER;
            // SAFETY: the filter is this thread's alone, and lives for the call.
            let made = unsafe { libc::syscall(libc::SYS_seccomp, mode, NEW_LISTENER, &program) };
            (made, Error::last_os_error().raw_os_error())
        })
        .join()
        .unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(refused, (-1, Some(libc::EBUSY)));
}
