//! A system call's way to the kernel's side of a channel and back.
#![cfg(any(windows, target_os = "macos", target_os = "linux"))]

use dsx_syscall::{Call, Channel, Reply, Request, DEBUG_PAIRS, KEYS};
use std::sync::Arc;
use std::time::Duration;

fn call(number: u64) -> Call {
    Call {
        number,
        arguments: [number + 1, 2, 3, 4, 5, 6],
        next: 7,
    }
}

/// A kernel's side that answers each call with the sum of its number and first argument.
fn kernel(channel: Arc<Channel>) -> std::thread::JoinHandle<u64> {
    std::thread::spawn(move || {
        let mut served = 0;
        while let Some(Request::Syscall(call)) = channel.next() {
            channel.answer(call.number + call.arguments[0]);
            served += 1;
        }
        served
    })
}

#[test]
fn fr48_a_call_reaches_the_kernel_side_and_its_answer_returns() {
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let kernel = kernel(channel.clone());
    for number in 0..10_000 {
        assert_eq!(channel.call(call(number)), Some(2 * number + 1));
    }
    channel.close();
    assert_eq!(kernel.join().unwrap(), 10_000);
}

#[test]
fn fr48_a_side_that_sleeps_is_woken_by_the_other() {
    // With no time awake, each side sleeps at once and every call wakes both.
    let channel = Arc::new(Channel::create(Duration::ZERO).unwrap());
    let kernel = kernel(channel.clone());
    for number in 0..2_000 {
        assert_eq!(channel.call(call(number)), Some(2 * number + 1));
    }
    // A call after both sides have slept for a while still gets through.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(channel.call(call(7)), Some(15));
    channel.close();
    assert_eq!(kernel.join().unwrap(), 2_001);
}

#[test]
fn fr48_closing_a_channel_releases_both_sides() {
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    // The kernel's side takes a call and never answers it.
    let stuck = {
        let channel = channel.clone();
        std::thread::spawn(move || {
            let first = channel.next();
            (first, channel.next())
        })
    };
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || channel.call(call(1)))
    };
    std::thread::sleep(Duration::from_millis(50));
    channel.close();
    assert_eq!(caller.join().unwrap(), None);
    assert_eq!(
        stuck.join().unwrap(),
        (Some(Request::Syscall(call(1))), None)
    );
    assert_eq!(channel.call(call(2)), None);
}

#[test]
fn fr48_another_end_opened_from_the_handles_shares_the_channel() {
    let channel = Channel::create(Channel::SPIN).unwrap();
    // Within one process the two ends cannot both own the same handles, so the second end
    // is never dropped.
    // SAFETY: the handles are this process's own, and `other` is leaked, so only `channel`
    // closes them.
    let other = std::mem::ManuallyDrop::new(Arc::new(unsafe {
        Channel::open(channel.handles(), Channel::SPIN).unwrap()
    }));
    let kernel = kernel(Arc::clone(&other));
    assert_eq!(channel.call(call(20)), Some(41));
    channel.close();
    assert_eq!(kernel.join().unwrap(), 1);
}

#[cfg(windows)]
#[test]
fn fr52_a_process_the_owner_starts_does_not_inherit_a_channel() {
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    let channel = Channel::create(Duration::ZERO).unwrap();
    for handle in channel.handles() {
        let mut flags = 0;
        // SAFETY: the handle is the channel's own and open; the call writes its flags.
        let read = unsafe { GetHandleInformation(handle as HANDLE, &mut flags) };
        assert_ne!(read, 0);
        assert_eq!(
            flags & HANDLE_FLAG_INHERIT,
            0,
            "a process is given its channels, they do not come with being started"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn fr52_a_process_the_owner_starts_does_not_inherit_a_channel() {
    let channel = Channel::create(Duration::ZERO).unwrap();
    let fd = channel.handles()[0] as i32;
    // SAFETY: the descriptor is the channel's own and open.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert_ne!(flags, -1);
    assert_ne!(
        flags & libc::FD_CLOEXEC,
        0,
        "a process is given its channels, they do not come with being started"
    );
}

#[test]
fn nfr1_a_long_wait_is_told_of_once_and_goes_on() {
    let channel = Arc::new(Channel::create(Duration::ZERO).unwrap());
    let there = channel.clone();
    let (told, hears) = std::sync::mpsc::channel();
    let caller = std::thread::spawn(move || {
        let told = || told.send(()).unwrap();
        let quick = Duration::from_secs(60);
        let first = there.request_or_after(Request::Syscall(call(1)), quick, &told);
        assert!(matches!(first, Some(Reply::Return(2))));
        let soon = Duration::from_millis(10);
        there.request_or_after(Request::Syscall(call(2)), soon, &told)
    });
    channel.next().expect("a call");
    channel.answer(2);
    channel.next().expect("another call");
    hears.recv().expect("told of the long wait");
    std::thread::sleep(Duration::from_millis(50));
    channel.answer(3);
    assert!(matches!(caller.join().unwrap(), Some(Reply::Return(3))));
    assert!(hears.recv().is_err(), "told of more than one long wait");
}

#[test]
fn fr48_an_arm64_exception_and_its_debug_registers_pass_whole() {
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let thread = {
        let channel = channel.clone();
        std::thread::spawn(move || {
            channel.request(Request::Exception {
                syndrome: 0x9600_0045,
                address: 0xdead_beef_f000,
            })
        })
    };
    assert_eq!(
        channel.next(),
        Some(Request::Exception {
            syndrome: 0x9600_0045,
            address: 0xdead_beef_f000,
        })
    );
    let pairs: [u64; DEBUG_PAIRS] = std::array::from_fn(|index| 0x1000 + index as u64);
    channel.reply(Reply::SetDebugPairs(pairs));
    assert_eq!(thread.join().unwrap(), Some(Reply::SetDebugPairs(pairs)));
    channel.close();
}

#[test]
fn fr48_an_arm64_threads_pointer_authentication_keys_pass_whole() {
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let keys: [u64; KEYS] = std::array::from_fn(|index| 0x5eed_0000 + index as u64);
    let thread = {
        let channel = channel.clone();
        std::thread::spawn(move || channel.request(Request::KeysSet { taken: true }))
    };
    assert_eq!(channel.next(), Some(Request::KeysSet { taken: true }));
    channel.reply(Reply::SetKeys {
        keys,
        enabled: 0b0101,
    });
    assert_eq!(
        thread.join().unwrap(),
        Some(Reply::SetKeys {
            keys,
            enabled: 0b0101
        })
    );
    channel.close();
}

/// The kernel's side may see a request, answer it and let the thread go again while the thread is
/// still in the middle of asking. The thread's next request has to ring all the same.
#[cfg(target_os = "linux")]
#[test]
fn fr49_a_thread_let_go_rings_for_each_request_however_soon_it_is_answered() {
    const ROUNDS: u64 = 200_000;
    // SAFETY: plain values; the descriptor is this test's own until its end.
    let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    assert!(bell >= 0);
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    // SAFETY: the bell is closed after the thread that asks has ended.
    unsafe { channel.rings(bell as usize) };
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || (0..ROUNDS).all(|number| channel.call(call(number)).is_some()))
    };
    let mut lost = None;
    for number in 0..ROUNDS {
        // The first request finds nobody who let its thread go. Then every other one is taken the
        // moment it is seen, and the one after it is waited for by the bell alone.
        while !channel.asked() {
            if number % 2 == 0 {
                std::hint::spin_loop();
                continue;
            }
            let mut waits = libc::pollfd {
                fd: bell,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one entry, which lives for the call.
            let rung = unsafe { libc::poll(&mut waits, 1, 10_000) };
            let mut count = 0u64;
            // SAFETY: the eight bytes live for the call, which does not wait.
            unsafe { libc::read(bell, std::ptr::from_mut(&mut count).cast(), 8) };
            if rung == 0 {
                lost = Some(number);
                break;
            }
        }
        if lost.is_some() {
            break;
        }
        assert!(matches!(channel.next(), Some(Request::Syscall(_))));
        channel.let_go(Reply::Return(number));
    }
    // Closed only for a caller that nobody would answer: one that has not taken its last answer
    // yet when the channel closes is told that it closed instead.
    if lost.is_some() {
        channel.close();
    }
    let answered = caller.join().unwrap();
    // SAFETY: nobody rings it any more.
    unsafe { libc::close(bell) };
    assert_eq!(lost, None, "this request did not ring");
    assert!(answered);
}

/// What a thread that was let go ran is what its own clock says: its own code, and neither its sleep
/// nor its wait for the answer. What the host's kernel did for it is told apart from its own code.
#[cfg(target_os = "linux")]
#[test]
fn fr48_a_thread_let_go_says_how_long_it_ran() {
    const RUN: Duration = Duration::from_millis(40);
    const SLEEP: Duration = Duration::from_millis(200);
    // Runs for `RUN` of the thread's own clock, which it looks at between two rounds of `work`.
    fn run(mut work: impl FnMut()) {
        let ran_here = || {
            let mut now = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: the call writes one time.
            unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
            Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
        };
        let from = ran_here();
        while ran_here() - from < RUN {
            work();
        }
    }
    // SAFETY: plain values; the descriptor is this test's own until its end.
    let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
    assert!(bell >= 0);
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    // SAFETY: the bell is closed after the thread that asks has ended.
    unsafe { channel.rings(bell as usize) };
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || {
            assert!(channel.call(call(1)).is_some());
            run(|| (0..10_000).for_each(|_| std::hint::spin_loop()));
            assert!(channel.call(call(2)).is_some());
            std::thread::sleep(SLEEP);
            assert!(channel.call(call(3)).is_some());
            let mut zeroes = vec![0u8; 1 << 20];
            let mut file = std::fs::File::open("/dev/zero").unwrap();
            run(|| std::io::Read::read_exact(&mut file, &mut zeroes).unwrap());
            assert!(channel.call(call(4)).is_some());
        })
    };
    let mut ran = Vec::new();
    for number in 0..4 {
        // The first request finds nobody who let its thread go. Each after it rings, and is taken
        // once it is there, as the kernel's process does.
        while number > 0 && !channel.asked() {
            let mut waits = libc::pollfd {
                fd: bell,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one entry, which lives for the call.
            assert_eq!(unsafe { libc::poll(&mut waits, 1, 10_000) }, 1, "{ran:?}");
            let mut count = 0u64;
            // SAFETY: the eight bytes live for the call.
            unsafe { libc::read(bell, std::ptr::from_mut(&mut count).cast(), 8) };
        }
        assert!(matches!(channel.next(), Some(Request::Syscall(_))));
        ran.push(channel.ran().map(Duration::from_nanos));
        channel.let_go(Reply::Return(0));
    }
    caller.join().unwrap();
    // SAFETY: nobody rings it any more.
    unsafe { libc::close(bell) };
    let whole = |[own, host]: [Duration; 2]| own + host;
    // Nobody had let it go before its first request.
    assert_eq!(whole(ran[0]), Duration::ZERO);
    // Between its two looks at the clock it ran as long, whatever the host found at its ticks.
    assert!(whole(ran[1]) >= RUN, "{ran:?}");
    assert!(whole(ran[2]) < SLEEP / 2, "{ran:?}");
    assert!(whole(ran[3]) >= RUN, "{ran:?}");
    // The host shares it out by its ticks, of which there are some in each stretch.
    assert!(ran[1][0] > ran[1][1], "{ran:?}");
    assert!(ran[3][1] > ran[3][0], "{ran:?}");
}
