//! A guest thread's calls that hand over to the kernel's side with one call of the host's: the thread is
//! never left in it, whatever else either side does at that moment.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use dsx_syscall::channel::{Channels, Order, Stayed};
use dsx_syscall::{hand, Call, Channel, Reply, Request};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, OnceLock, Weak};
use std::time::Duration;

const CALLS: u64 = 20_000;
/// Long enough for any computer: a thread that is left in its call never comes back.
const LONG: Duration = Duration::from_secs(120);

fn call(number: u64) -> Call {
    Call {
        number,
        arguments: [number + 1, 2, 3, 4, 5, 6],
        next: 7,
    }
}

/// The guest's end of the first channel in `file`, which stays mapped.
fn mapped(file: RawFd) -> u64 {
    let both = libc::PROT_READ | libc::PROT_WRITE;
    // SAFETY: a new shared mapping of a file that is longer.
    let at = unsafe {
        let len = dsx_syscall::pass::CHANNEL_LEN;
        libc::mmap(std::ptr::null_mut(), len, both, libc::MAP_SHARED, file, 0)
    };
    assert_ne!(at, libc::MAP_FAILED);
    at as u64
}

/// Waits for `listener` on a thread of its own, as the kernel's process has its loop do.
fn later(channel: Arc<OnceLock<Weak<Channel>>>, times: mpsc::Sender<()>) -> hand::Later {
    Box::new(move |listener| {
        let (channel, times) = (channel.clone(), times.clone());
        // SAFETY: the caller's listener is open; the copy is the thread's.
        let listener = unsafe { OwnedFd::from_raw_fd(libc::dup(listener)) };
        std::thread::spawn(move || {
            let mut waits = libc::pollfd {
                fd: listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            loop {
                // SAFETY: the one is this frame's.
                while unsafe { libc::poll(&mut waits, 1, -1) } < 1 {}
                let _ = times.send(());
                let channel = channel.get().and_then(Weak::upgrade);
                if !channel.is_some_and(|channel| channel.hears_late()) {
                    return;
                }
            }
        });
    })
}

/// What the host says that the thread `number` of this process waits in: the call and its arguments, and where
/// in the host's kernel. Empty for one that ended.
fn does(number: i32) -> String {
    let says = |what: &str| {
        let said = std::fs::read_to_string(format!("/proc/self/task/{number}/{what}"));
        said.unwrap_or_else(|why| why.to_string())
    };
    format!("{} at {}", says("syscall").trim(), says("wchan").trim())
}

/// Runs `guest` on a thread that hands over, and `kernel` as its kernel's side once that hears it. `None` on a
/// host that has no such call.
fn both(
    guest: impl FnOnce(&Channel) + Send + 'static,
    kernel: impl FnOnce(&Arc<Channel>, u64) + Send + 'static,
) -> Option<usize> {
    if let Err(why) = hand::possible() {
        println!("not on this host: {why}");
        return None;
    }
    let channels = Channels::new().unwrap();
    let channel = Arc::new(channels.channel(Channel::SPIN).unwrap());
    let at = mapped(channels.file().as_raw_fd());
    let (ended, ends) = mpsc::channel();
    let guests_end = ended.clone();
    let seen = channel.clone();
    let numbers: Arc<[AtomicI32; 2]> = Arc::default();
    let (guests, kernels) = (numbers.clone(), numbers.clone());
    std::thread::spawn(move || {
        // SAFETY: the call has no arguments.
        guests[0].store(unsafe { libc::gettid() }, Ordering::SeqCst);
        // SAFETY: plain values, and a mapping that stays.
        let thread = unsafe {
            assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
            Channel::mapped(at, Channel::SPIN)
        };
        thread.offers_to_hand_over();
        assert_eq!(
            thread.request(Request::Start { place: 1 }),
            Some(Reply::Resume)
        );
        guest(&thread);
        let _ = guests_end.send("the guest's thread");
    });
    let (times, late) = mpsc::channel();
    std::thread::spawn(move || {
        // SAFETY: the call has no arguments.
        kernels[1].store(unsafe { libc::gettid() }, Ordering::SeqCst);
        assert_eq!(channel.next(), Some(Request::Start { place: 1 }));
        let number = channel.offered().expect("the thread offers");
        // SAFETY: the thread is of this process, and nobody else has the number.
        let listener = unsafe { OwnedFd::from_raw_fd(number as RawFd) };
        let known = Arc::new(OnceLock::new());
        let _ = known.set(Arc::downgrade(&channel));
        channel.hears(listener, later(known, times)).unwrap();
        assert_eq!(channel.offered(), None);
        channel.reply_near(Reply::Resume);
        kernel(&channel, at);
        let _ = ended.send("the kernel's side");
    });
    let mut left = vec!["the guest's thread", "the kernel's side"];
    while !left.is_empty() {
        let Ok(one) = ends.recv_timeout(LONG) else {
            let [thread, kernel] = [0, 1].map(|it| does(numbers[it].load(Ordering::SeqCst)));
            // Whether it stands still or is only slow.
            let first = seen.at();
            std::thread::sleep(Duration::from_secs(1));
            panic!(
                "{left:?} never came to the end\n{first}\na second later: {}\nthe thread: {thread}\nthe \
                 kernel's side: {kernel}",
                seen.at()
            );
        };
        left.retain(|it| *it != one);
    }
    Some(late.try_iter().count())
}

/// Carries out what the thread that maps would, which another one of the guest's process is.
fn carries_out(orders: [Order; 2]) {
    for (number, [a, b, c, d, e, f]) in orders {
        // SAFETY: the words are in the channel's mapping, which stays.
        assert!(unsafe { libc::syscall(number, a, b, c, d, e, f) } >= 0);
    }
}

fn asks_all(thread: &Channel) {
    for number in 0..CALLS {
        assert_eq!(thread.call(call(number)), Some(number * 2), "call {number}");
    }
}

/// Answers every call as `answers` does, near the thread, while another thread breaks it off all the time.
fn answers_all(channel: &Arc<Channel>, answers: impl Fn(u64, Reply)) {
    let (broken, over) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let breaks = std::thread::spawn({
        let (channel, broken, over) = (channel.clone(), broken.clone(), over.clone());
        move || {
            while !over.load(Ordering::SeqCst) {
                broken.store(true, Ordering::SeqCst);
                channel.break_off();
                std::thread::sleep(Duration::from_micros(50));
            }
        }
    });
    for number in 0..CALLS {
        while channel.stay(|| broken.swap(false, Ordering::SeqCst)) != Stayed::Asked {}
        assert_eq!(channel.next_asked(), Some(Request::Syscall(call(number))));
        answers(number, Reply::Return(number * 2));
    }
    over.store(true, Ordering::SeqCst);
    breaks.join().unwrap();
}

#[test]
fn nfr4_a_thread_that_hands_over_has_each_answer_whatever_else_wakes_the_kernels_side() {
    both(asks_all, |channel, _| {
        let near = channel.clone();
        answers_all(channel, move |_, reply| near.reply_near(reply));
    });
}

/// The kernel's side answers and waits for what comes next in one step. The thread may have asked again by the time
/// that this side looks.
#[test]
fn nfr4_a_thread_that_hands_over_has_each_answer_that_is_given_with_the_next_wait() {
    both(asks_all, |channel, _| {
        while channel.stay(|| false) != Stayed::Asked {}
        let mut asked = channel.next_asked();
        for number in 0..CALLS {
            assert_eq!(asked, Some(Request::Syscall(call(number))));
            if number % 7 == 0 {
                std::thread::yield_now();
            }
            let reply = Reply::Return(number * 2);
            if number + 1 == CALLS {
                return channel.reply_near(reply);
            }
            asked = channel.reply_and_next(reply);
        }
    });
}

/// The host has the thread go on where the kernel's side runs, maybe before that side sleeps. The thread finds it
/// asleep all the same, and hands over at once: were it to wait awake, it would keep the other from the processor.
#[test]
fn nfr4_a_thread_that_calls_again_at_once_does_not_wait_awake() {
    const AGAIN: u64 = 200;
    /// How long the kernel's side is kept from its sleep.
    const KEPT: Duration = Duration::from_millis(1);
    let used = || {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: room for the answer.
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
        Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
    };
    both(
        move |thread| {
            let before = used();
            for number in 0..AGAIN {
                assert_eq!(thread.call(call(number)), Some(number * 2));
            }
            let took = used() - before;
            println!("{AGAIN} calls took the thread {took:?} on a processor");
            assert!(took < Channel::SPIN * AGAIN as u32, "it waited awake");
        },
        |channel, _| {
            for number in 0..AGAIN {
                while channel.stay(|| false) != Stayed::Asked {}
                assert_eq!(channel.next_asked(), Some(Request::Syscall(call(number))));
                channel.reply_near(Reply::Return(number * 2));
                assert_ne!(channel.kernel_side(), "awake, or being woken");
                std::thread::sleep(KEPT);
            }
        },
    );
}

/// A touch that a thread of the process answers lets the thread go on as it is taken, long before the answer: it
/// waits awake for that, and the calls between go on as any.
#[test]
fn nfr1_a_thread_goes_on_as_a_touch_is_taken_that_its_process_answers() {
    static WAKES: AtomicU32 = AtomicU32::new(0);
    let touch = |number: u64| Request::Memory {
        address: number * 0x1000,
        write: true,
        execute: false,
    };
    both(
        move |thread| {
            // SAFETY: the word is this program's for good.
            unsafe { thread.wakes(WAKES.as_ptr() as u64) };
            for number in 0..CALLS {
                match number % 3 {
                    0 => assert_eq!(thread.call(call(number)), Some(number * 2)),
                    _ => assert_eq!(thread.request(touch(number)), Some(Reply::Resume)),
                }
            }
        },
        move |channel, at| {
            for number in 0..CALLS {
                while channel.stay(|| false) != Stayed::Asked {}
                let asked = channel.next_asked();
                if number % 3 == 0 {
                    assert_eq!(asked, Some(Request::Syscall(call(number))));
                    channel.reply_near(Reply::Return(number * 2));
                    continue;
                }
                assert_eq!(asked, Some(touch(number)));
                // It was guessed wrong now and then: this side answers itself.
                match number % 5 {
                    0 => channel.reply_near(Reply::Resume),
                    1 => {
                        std::thread::sleep(Duration::from_micros(60));
                        carries_out(channel.answer_later(Reply::Resume, at));
                    }
                    _ => carries_out(channel.answer_later(Reply::Resume, at)),
                }
            }
        },
    );
}

/// The answer that another thread of the guest's process gives comes to a thread that is out of its call.
#[test]
fn nfr4_a_thread_that_hands_over_has_an_answer_that_a_thread_of_its_process_gives() {
    both(asks_all, |channel, at| {
        let near = channel.clone();
        answers_all(channel, move |number, reply| {
            if number % 3 != 0 {
                return near.reply_near(reply);
            }
            let orders = near.answer_later(reply, at);
            if number % 2 == 0 {
                // After the thread waited awake, too.
                std::thread::sleep(Duration::from_micros(60));
            }
            carries_out(orders);
        });
    });
}

/// The thread says that it waits in a call of the host's, and goes on to that also when the kernel's side goes
/// away at that moment.
#[test]
fn nfr5_a_thread_that_says_it_waits_is_not_left_in_the_call_that_says_so() {
    const WAITS: u64 = 5_000;
    both(
        |thread| {
            for number in 0..WAITS {
                for _ in 0..number % 300 {
                    std::hint::spin_loop();
                }
                thread.waits_in(&call(number), 0);
                thread.waits_no_more();
                assert_eq!(thread.call(call(number)), Some(number * 2));
            }
        },
        |channel, _| {
            for number in 0..WAITS {
                // Away from the thread but where it asked, as when a processor is wanted elsewhere.
                if channel.stay(|| number % 5 == 0) != Stayed::Asked && channel.go() {
                    while !channel.asked() {
                        std::thread::yield_now();
                    }
                }
                assert_eq!(channel.next_asked(), Some(Request::Syscall(call(number))));
                channel.reply_near(Reply::Return(number * 2));
            }
        },
    );
}

/// The kernel's side goes away and comes back between a request and its answer, which it gives itself or leaves to
/// a thread that gives several late, as a process that changes its memory map while its threads start does.
#[test]
fn nfr5_a_thread_is_not_left_in_its_call_whoever_answers_and_however_late() {
    both(asks_all, |channel, at| {
        let (gives, given) = mpsc::channel::<[Order; 2]>();
        std::thread::spawn(move || {
            for (number, orders) in given.into_iter().enumerate() {
                if number % 7 == 0 {
                    std::thread::sleep(Duration::from_micros(60));
                }
                carries_out(orders);
            }
        });
        let near = channel.clone();
        answers_all(channel, move |number, reply| {
            if number % 5 == 0 {
                // Away until the thread asks again, which rings nobody here: near again at once.
                near.will_ring();
            }
            match number % 3 {
                0 => gives.send(near.answer_later(reply, at)).unwrap(),
                1 => near.reply(reply),
                _ => near.reply_near(reply),
            }
        });
    });
}
