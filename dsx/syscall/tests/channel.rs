//! A system call's way to the kernel's side of a channel and back.
#![cfg(any(windows, target_os = "macos", target_os = "linux"))]

use dsx_syscall::channel::{FRAME, STATE};
use dsx_syscall::{Call, Channel, Frame, Reply, Request, DEBUG_PAIRS, KEYS};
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
fn nfr5_a_request_that_is_not_there_is_not_waited_for() {
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    assert_eq!(channel.next_asked(), None);
    assert!(!channel.closed());
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || channel.call(call(1)))
    };
    while !channel.asked() {
        std::thread::yield_now();
    }
    assert_eq!(channel.next_asked(), Some(Request::Syscall(call(1))));
    // Taken once: it is not there again until the thread asks again.
    assert_eq!(channel.next_asked(), None);
    channel.answer(3);
    assert_eq!(caller.join().unwrap(), Some(3));
    channel.close();
    assert_eq!(channel.next_asked(), None);
    assert!(channel.closed());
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
        let told = || {
            told.send(there.answered()).unwrap();
            None
        };
        let quick = Duration::from_secs(60);
        let first = there.request_or_after(Request::Syscall(call(1)), quick, &told);
        assert!(matches!(first, Some(Reply::Return(2))));
        let soon = Duration::from_millis(10);
        there.request_or_after(Request::Syscall(call(2)), soon, &told)
    });
    channel.next().expect("a call");
    channel.answer(2);
    channel.next().expect("another call");
    let answered = hears.recv().expect("told of the long wait");
    assert!(!answered, "it is told while it waits");
    std::thread::sleep(Duration::from_millis(50));
    assert!(!channel.answered());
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
fn nfr2_a_touch_in_a_process_the_host_refused_memory_passes_whole() {
    for (write, execute) in [(false, false), (true, false), (false, true)] {
        let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
        let touch = Request::Refused {
            address: 0x7fff_dead_b000,
            write,
            execute,
        };
        let thread = {
            let (channel, touch) = (channel.clone(), touch.clone());
            std::thread::spawn(move || channel.request(touch))
        };
        assert_eq!(channel.next(), Some(touch));
        channel.reply(Reply::Resume);
        assert_eq!(thread.join().unwrap(), Some(Reply::Resume));
    }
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

/// The kernel's side waits awake for a moment and lets the thread go when that is over, which may be while
/// the thread is in the middle of asking. That request is seen then, or rings.
#[cfg(target_os = "linux")]
#[test]
fn nfr5_a_thread_that_asks_as_it_is_let_go_is_heard() {
    const ROUNDS: u64 = 200_000;
    // SAFETY: plain values; the descriptor is this test's own until its end.
    let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    assert!(bell >= 0);
    let channel = Arc::new(Channel::create(Duration::from_micros(1)).unwrap());
    // SAFETY: the bell is closed after the thread that asks has ended.
    unsafe { channel.rings(bell as usize) };
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || {
            (0..ROUNDS).all(|number| {
                // Before, at and after the end of that moment, whatever the processor.
                (0..number % 256).for_each(|_| std::hint::spin_loop());
                channel.call(call(number)).is_some()
            })
        })
    };
    let mut lost = None;
    'rounds: for number in 0..ROUNDS {
        if !channel.asks_soon() {
            channel.will_ring();
            while !channel.asked() {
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
                    lost = Some((number, channel.stage()));
                    break 'rounds;
                }
            }
        }
        assert!(matches!(channel.next_asked(), Some(Request::Syscall(_))));
        channel.reply(Reply::Return(number));
    }
    // Closed only for a caller that nobody would answer.
    if lost.is_some() {
        channel.close();
    }
    let answered = caller.join().unwrap();
    // SAFETY: nobody rings it any more.
    unsafe { libc::close(bell) };
    assert_eq!(lost, None, "this request did not ring");
    assert!(answered);
}

/// Who changes the process's memory is woken as a thread asks for what needs it, and by no other
/// request, nor by one whose change the kernel's process makes itself.
#[cfg(target_os = "linux")]
#[test]
fn nfr1_only_a_request_that_changes_memory_wakes_who_changes_it() {
    use std::sync::atomic::AtomicU32;
    static WORD: AtomicU32 = AtomicU32::new(0);
    static DESCRIPTORS: AtomicU32 = AtomicU32::new(0);
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    // SAFETY: a word of the test's own, for as long as it runs.
    unsafe {
        channel.wakes(WORD.as_ptr() as u64);
        channel.wakes_for_descriptors(DESCRIPTORS.as_ptr() as u64);
    }
    let kernel = {
        let channel = channel.clone();
        std::thread::spawn(move || {
            while channel.next().is_some() {
                channel.reply(Reply::Resume);
            }
        })
    };
    let waits = |word: &'static AtomicU32| {
        std::thread::spawn(move || {
            // SAFETY: the word is a static's. Only a wake ends the wait: nothing changes the word.
            unsafe {
                let none = std::ptr::null::<libc::timespec>();
                libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAIT, 0, none)
            }
        })
    };
    let (waiter, descriptors) = (waits(&WORD), waits(&DESCRIPTORS));
    // getppid(), which has nothing to do with memory.
    let other = if cfg!(target_arch = "x86_64") {
        110
    } else {
        173
    };
    for _ in 0..2_000 {
        channel.request(Request::Syscall(call(other)));
    }
    assert!(!waiter.is_finished(), "a call without memory woke it");
    let touch = || Request::Memory {
        address: 0x1000,
        write: true,
        execute: false,
    };
    for _ in 0..2_000 {
        channel.kernel_changes();
        channel.request(touch());
    }
    assert!(!waiter.is_finished(), "a change of the kernel's woke it");
    // It is said of one request alone.
    while !waiter.is_finished() {
        channel.request(touch());
    }
    assert_eq!(waiter.join().unwrap(), 0);
    // Nor does any of them wake who has the descriptors.
    assert!(!descriptors.is_finished(), "a change of memory woke it");
    while !descriptors.is_finished() {
        channel.descriptor_goes();
        channel.request(Request::Syscall(call(other)));
    }
    assert_eq!(descriptors.join().unwrap(), 0);
    channel.close();
    kernel.join().unwrap();
}

/// How often a thread that makes `request` sleeps until its answer, when the kernel's side takes the
/// request after `before` and answers it `after` that.
#[cfg(target_os = "linux")]
fn sleeps(request: Request, awake: Duration, before: Duration, after: Duration) -> i64 {
    use std::sync::atomic::AtomicU32;
    static WORD: AtomicU32 = AtomicU32::new(0);
    let channel = Arc::new(Channel::create(awake).unwrap());
    // SAFETY: a word of the test's own, for as long as it runs.
    unsafe { channel.wakes(WORD.as_ptr() as u64) };
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || {
            let slept = || {
                // SAFETY: a zeroed value is a valid one, and it lives for the call.
                unsafe {
                    let mut used: libc::rusage = std::mem::zeroed();
                    assert_eq!(libc::getrusage(libc::RUSAGE_THREAD, &mut used), 0);
                    used.ru_nvcsw
                }
            };
            let had = slept();
            assert!(channel.request(request).is_some());
            slept() - had
        })
    };
    while !channel.asked() {
        std::thread::yield_now();
    }
    std::thread::sleep(before);
    assert!(channel.next().is_some());
    std::thread::sleep(after);
    channel.reply(Reply::Resume);
    caller.join().unwrap()
}

/// What ends in a change of the memory takes the kernel's process longer than an ordinary call, so
/// the thread stays awake as long again once the kernel has begun with it, and no longer.
#[cfg(target_os = "linux")]
#[test]
fn nfr1_a_thread_waits_awake_again_once_the_kernel_works_on_its_memory() {
    let touch = || Request::Memory {
        address: 0x1000,
        write: true,
        execute: false,
    };
    let other = Request::Syscall(call(if cfg!(target_arch = "x86_64") {
        110
    } else {
        173
    }));
    let [awake, before, after, long] = [2_000, 1_000, 1_500, 3_000].map(Duration::from_millis);
    assert_eq!(sleeps(touch(), awake, before, after), 0);
    assert!(sleeps(other, awake, before, after) > 0);
    assert!(
        sleeps(touch(), awake, before, long) > 0,
        "it waits once more, not on and on"
    );
}

/// The channels of a process's threads are parts of one file. One that is gone leaves nothing of what
/// was in it to the next that has its part, and no memory.
#[cfg(target_os = "linux")]
#[test]
fn nfr1_channels_in_one_file_are_apart_and_take_memory_only_while_they_are_there() {
    use dsx_syscall::channel::Channels;
    use std::os::fd::AsRawFd;
    let channels = Channels::new().unwrap();
    let blocks = || {
        // SAFETY: zeroed is a valid value of the plain structure, which the call fills.
        unsafe {
            let mut about: libc::stat = std::mem::zeroed();
            assert_eq!(libc::fstat(channels.file().as_raw_fd(), &mut about), 0);
            about.st_blocks
        }
    };
    assert_eq!(blocks(), 0);
    let make = || Arc::new(channels.channel(Channel::SPIN).unwrap());
    let (first, second) = (make(), make());
    assert_ne!(first.place(), second.place());
    let kernels = [kernel(first.clone()), kernel(second.clone())];
    for number in 0..100 {
        assert_eq!(first.call(call(number)), Some(2 * number + 1));
        assert_eq!(second.call(call(number + 7)), Some(2 * number + 15));
    }
    first.say_last(&["the first's"]);
    first.close();
    second.close();
    assert_eq!(kernels.map(|it| it.join().unwrap()), [100, 100]);
    assert_eq!(second.last_words(), None);
    let place = first.place();
    let both = blocks();
    drop(first);
    assert_eq!(blocks(), both / 2);
    let next = make();
    assert_eq!(next.place(), place);
    assert_eq!(next.last_words(), None);
    assert!(!next.left());
    let kernel = kernel(next.clone());
    assert_eq!(next.call(call(1)), Some(3), "it is open again");
    next.close();
    assert_eq!(kernel.join().unwrap(), 1);
}

/// The kernel's side stays near a thread that runs on, and lets it go whenever something else wants it:
/// at any moment of the thread's next request. Each request is found all the same, by the side that
/// stayed or by the bell.
#[cfg(target_os = "linux")]
#[test]
fn fr49_no_request_is_lost_as_the_kernels_side_stays_near_or_leaves() {
    use dsx_syscall::channel::Stayed;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    const ROUNDS: u64 = 100_000;
    // SAFETY: plain values; the descriptor is this test's own until its end.
    let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    assert!(bell >= 0);
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    // SAFETY: the bell is closed after the thread that asks has ended.
    unsafe { channel.rings(bell as usize) };
    let (wanted, over) = (
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || (0..ROUNDS).all(|number| channel.call(call(number)).is_some()))
    };
    // Something else wants the kernel's side again and again.
    let other = {
        let (channel, wanted, over) = (channel.clone(), wanted.clone(), over.clone());
        std::thread::spawn(move || {
            while !over.load(Ordering::Relaxed) {
                wanted.store(1, Ordering::SeqCst);
                channel.break_off();
                (0..200).for_each(|_| std::hint::spin_loop());
            }
        })
    };
    assert!(matches!(channel.next(), Some(Request::Syscall(_))));
    let (mut lost, mut left) = (None, 0u64);
    for number in 1..ROUNDS {
        channel.reply_near(Reply::Return(number));
        let mut asked = false;
        while !asked {
            match channel.stay(|| wanted.swap(0, Ordering::SeqCst) != 0) {
                Stayed::Asked => asked = true,
                Stayed::Waits => unreachable!("the thread makes no call of the host's"),
                // Every other time it comes back to the thread.
                Stayed::Broken if number % 2 == 0 => {}
                Stayed::Broken => {
                    asked = !channel.go();
                    if !asked {
                        left += 1;
                        break;
                    }
                }
            }
        }
        while !channel.asked() {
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
    }
    match lost {
        Some(_) => channel.close(),
        None => channel.reply(Reply::Return(0)),
    }
    let answered = caller.join().unwrap();
    over.store(true, Ordering::Relaxed);
    other.join().unwrap();
    // SAFETY: nobody rings it any more.
    unsafe { libc::close(bell) };
    assert_eq!(lost, None, "this request was not found");
    assert!(answered);
    assert!(left > 0, "the kernel's side never left");
}

/// A thread that waits in a call of the host's is not stayed with: the kernel's side hears of it.
#[test]
fn fr49_the_kernels_side_leaves_a_thread_that_waits_in_the_host() {
    use dsx_syscall::channel::Stayed;
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || {
            assert!(channel.call(call(1)).is_some());
            // The kernel's side sleeps by now, or finds it before it does.
            std::thread::sleep(Duration::from_millis(20));
            channel.waits_in(&call(7), 0x1000);
        })
    };
    assert!(matches!(channel.next(), Some(Request::Syscall(_))));
    channel.reply_near(Reply::Return(0));
    assert_eq!(channel.stay(|| false), Stayed::Waits);
    assert_eq!(
        channel.waiting().map(|(call, at)| (call.number, at)),
        Some((7, 0x1000))
    );
    caller.join().unwrap();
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

/// On every host, also where a thread is let go only to do something for the kernel: what it ran
/// before is not counted as what it ran since.
#[test]
fn fr48_a_thread_let_go_counts_nothing_of_what_it_ran_before() {
    const BEFORE: Duration = Duration::from_millis(400);
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let caller = std::thread::spawn({
        let channel = channel.clone();
        move || {
            let began = std::time::Instant::now();
            while began.elapsed() < BEFORE {
                std::hint::spin_loop();
            }
            assert!(channel.call(call(1)).is_some());
            assert!(channel.call(call(2)).is_some());
        }
    });
    assert!(matches!(channel.next(), Some(Request::Syscall(_))));
    channel.let_go(Reply::Return(0));
    while !channel.asked() {
        std::thread::yield_now();
    }
    assert!(matches!(channel.next_asked(), Some(Request::Syscall(_))));
    let ran = Duration::from_nanos(channel.ran().iter().sum());
    channel.reply(Reply::Return(0));
    caller.join().unwrap();
    // It only asked again. Windows counts by its ticks, of 16 ms.
    assert!(ran < BEFORE / 4, "{ran:?}");
}

/// What a thread that was let go ran can be asked while it runs on and asks for nothing. Asking
/// takes nothing: the whole of it comes once the thread asks.
#[cfg(target_os = "linux")]
#[test]
fn fr48_a_thread_let_go_shows_what_it_ran_while_it_runs_on() {
    use std::os::unix::thread::JoinHandleExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    const RUN: Duration = Duration::from_millis(40);
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let caller = {
        let (channel, stop) = (channel.clone(), stop.clone());
        std::thread::spawn(move || {
            assert!(channel.call(call(1)).is_some());
            while !stop.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
            assert!(channel.call(call(2)).is_some());
        })
    };
    let mut clock = 0;
    // SAFETY: the thread is not joined before this test's end, and the call writes one number.
    let told = unsafe { libc::pthread_getcpuclockid(caller.as_pthread_t(), &mut clock) };
    assert_eq!(told, 0);
    let ran_there = || {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: the call writes one time.
        assert_eq!(unsafe { libc::clock_gettime(clock, &mut now) }, 0);
        Some(now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64)
    };
    let whole = |[own, host]: [u64; 2]| Duration::from_nanos(own + host);
    assert!(matches!(channel.next(), Some(Request::Syscall(_))));
    // One that waits for its answer runs nothing, and its clock is not asked.
    let runs = channel.runs(|| unreachable!("the thread waits for its answer"));
    assert_eq!(whole(runs), Duration::ZERO);
    channel.let_go(Reply::Return(0));
    let (began, mut shown) = (std::time::Instant::now(), Duration::ZERO);
    while shown < RUN {
        assert!(began.elapsed() < Duration::from_secs(30), "{shown:?}");
        std::thread::sleep(Duration::from_millis(5));
        let now = whole(channel.runs(ran_there));
        assert!(now >= shown, "{now:?} after {shown:?}");
        shown = now;
    }
    // A host that cannot say how long the thread ran has nothing to add.
    assert_eq!(whole(channel.runs(|| None)), Duration::ZERO);
    stop.store(true, Ordering::Relaxed);
    while !channel.asked() {
        std::thread::yield_now();
    }
    let asked = whole(channel.runs(|| unreachable!("the thread asked")));
    assert!(asked >= shown, "{asked:?} after {shown:?}");
    assert_eq!(whole(channel.ran()), asked);
    assert!(matches!(channel.next(), Some(Request::Syscall(_))));
    channel.reply(Reply::Return(0));
    caller.join().unwrap();
}

/// Each stretch of a request is counted where it belongs, whichever side slept.
#[cfg(feature = "counts")]
#[test]
fn nfr4_a_thread_counts_where_the_time_of_its_requests_went() {
    use dsx_syscall::channel::counts::{Sum, Work};
    let gettid = if cfg!(target_arch = "aarch64") {
        178
    } else {
        186
    };
    let channel = Arc::new(Channel::create(Duration::ZERO).unwrap());
    let end = channel.clone();
    let kernel = std::thread::spawn(move || {
        while let Some(request) = end.next() {
            match request {
                // It waits for something.
                Request::Syscall(call) if call.number == 1 => {
                    std::thread::sleep(Duration::from_millis(30));
                    end.answer(0);
                }
                Request::Syscall(_) => end.answer(4321),
                _ => end.reply(Reply::Resume),
            }
        }
    });
    assert_eq!(channel.counts().began, 0);
    // The kernel's side is asleep by now, and this one sleeps for each answer.
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(channel.call(call(gettid)), Some(4321));
    assert_eq!(channel.call(call(1)), Some(0));
    let touch = Request::Memory {
        address: 0,
        write: true,
        execute: false,
    };
    assert_eq!(channel.request(touch), Some(Reply::Resume));
    // A call that began in the compartment, and left it.
    channel.leaves_in(202);
    assert_eq!(channel.request(Request::Outside), Some(Reply::Resume));
    assert_eq!(channel.request(Request::Outside), Some(Reply::Resume));
    channel.did(Work::Ran, 5);
    channel.close();
    kernel.join().unwrap();

    let counts = channel.counts();
    let [calls, touches] = [0, 1].map(|kind| move |which| (kind, which));
    let sum = |(kind, which)| counts.sum(kind, which);
    assert_eq!(sum(calls(Sum::Asked)), 2);
    assert_eq!(sum(touches(Sum::Asked)), 1);
    assert!(sum(calls(Sum::TakerWoken)) >= 1);
    assert_eq!(sum(calls(Sum::Waits)), 1);
    assert!(sum(calls(Sum::Waited)) >= 29_000_000);
    // Each answer is in one place by its length, and 30 ms are past the last bound but one.
    assert_eq!(
        counts.lengths.map(|kind| kind.iter().sum::<u64>()),
        [2, 1, 2]
    );
    assert_eq!(counts.lengths[0][15], 1);
    assert!(sum(calls(Sum::ThreadWoken)) >= 1);
    // The one that waited was not answered soon, and nothing was asked soon after its answer
    // without being counted among those whose taker slept.
    assert!(sum(calls(Sum::ThreadSoon)) < sum(calls(Sum::Asked)));
    assert!(sum(touches(Sum::TakerSoon)) <= sum(touches(Sum::TakerWoken)));
    assert_eq!(counts.work(Work::Ran), 5);
    assert_eq!(counts.guest_thread, 4321);
    assert_eq!(counts.numbers[&gettid].0, 1);
    assert_eq!(counts.numbers[&202].0, 1);
    // What waited is no work, neither in a call's sum nor in the thread's.
    assert!(counts.numbers[&1].1 < 25_000_000);
    assert!(counts.busy() < 25_000_000);
    assert_eq!(counts.asked_on.iter().sum::<u64>(), 5);
    assert_eq!(counts.taken_on.iter().sum::<u64>(), 5);
    assert_eq!(counts.since(&counts).busy(), 0);
}

#[test]
fn fr48_a_threads_extended_state_goes_through_its_channel_whole() {
    let channel = Channel::create(Channel::SPIN).unwrap();
    for len in [STATE, 2696, 1099, 528, 0] {
        let area: Vec<u8> = (0..len).map(|at| (at * 7 + len) as u8).collect();
        assert!(channel.leave_state(&area));
        assert_eq!(channel.state_left(len as u64), Some(area));
    }
    assert!(!channel.leave_state(&[0; STATE + 1]));
    for more in [STATE as u64 + 1, u64::MAX] {
        assert_eq!(channel.state_left(more), None);
    }
}

#[test]
fn nfr4_registers_left_beside_a_request_are_there_until_it_is_answered() {
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let there = channel.clone();
    let frame: Frame = std::array::from_fn(|index| index as u64 * 3 + 1);
    let thread = std::thread::spawn(move || {
        there.leave_frame(&frame);
        assert_eq!(there.call(call(1)), Some(0));
        // The next one leaves none.
        assert_eq!(there.call(call(2)), Some(0));
    });
    for left in [Some(frame), None] {
        assert!(matches!(channel.next(), Some(Request::Syscall(_))));
        assert_eq!(channel.frame_left(), left);
        // As often as it is asked.
        assert_eq!(channel.frame_left(), left);
        channel.answer(0);
    }
    thread.join().unwrap();
}

#[test]
fn nfr5_a_request_is_told_by_what_it_carries_only_where_that_is_short() {
    assert_eq!(Request::Applied.told(), "Applied");
    assert_eq!(Request::Done(7).told(), "Done(7)");
    assert_eq!(Request::Frame([0x1234_5678; FRAME]).told(), "Frame");
    let call = Call {
        number: 202,
        arguments: [0x5000; 6],
        next: 0x4000,
    };
    assert_eq!(Request::Syscall(call).told(), "Syscall");
    assert_eq!(Reply::Host(call).name(), "Host");
}
