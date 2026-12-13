//! A system call's way to the kernel's side of a channel and back.
#![cfg(windows)]

use dsx_syscall::{Call, Channel, Request};
use std::sync::Arc;
use std::time::Duration;

fn call(number: u64) -> Call {
    Call {
        number,
        arguments: [number + 1, 2, 3, 4, 5, 6],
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
