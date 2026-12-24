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
fn nfr5_a_request_that_is_not_there_is_not_waited_for() {
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    assert_eq!(channel.take_asked(), None);
    assert!(!channel.closed());
    let caller = {
        let channel = channel.clone();
        std::thread::spawn(move || channel.call(call(1)))
    };
    while !channel.asked() {
        std::thread::yield_now();
    }
    assert_eq!(channel.take_asked(), Some(Request::Syscall(call(1))));
    // Taken once: it is not there again until the thread asks again.
    assert_eq!(channel.take_asked(), None);
    channel.answer(3);
    assert_eq!(caller.join().unwrap(), Some(3));
    channel.close();
    assert_eq!(channel.take_asked(), None);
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

/// Who changes the process's memory is woken as a thread asks for what needs it, and by no other
/// request, nor by one whose change the kernel's process makes itself.
#[cfg(target_os = "linux")]
#[test]
fn nfr1_only_a_request_that_changes_memory_wakes_who_changes_it() {
    use std::sync::atomic::AtomicU32;
    static WORD: AtomicU32 = AtomicU32::new(0);
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    // SAFETY: a word of the test's own, for as long as it runs.
    unsafe { channel.wakes(WORD.as_ptr() as u64) };
    let kernel = {
        let channel = channel.clone();
        std::thread::spawn(move || {
            while channel.next().is_some() {
                channel.reply(Reply::Resume);
            }
        })
    };
    let waiter = std::thread::spawn(|| {
        // SAFETY: the word is a static's. Only a wake ends the wait: nothing changes the word.
        unsafe {
            let none = std::ptr::null::<libc::timespec>();
            libc::syscall(libc::SYS_futex, WORD.as_ptr(), libc::FUTEX_WAIT, 0, none)
        }
    });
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
