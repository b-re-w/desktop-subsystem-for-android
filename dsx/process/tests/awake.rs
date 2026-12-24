//! What a guest has a time to do is timed by the clock that stands still while the computer
//! sleeps, in every program and without a call that sets it up.

use dsx_process::awake::now;
use std::time::Duration;

/// How long the computer has been awake, asked of the system here.
#[cfg(windows)]
fn awake() -> Duration {
    #[link(name = "kernel32")]
    extern "system" {
        fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32;
    }
    let mut time = 0;
    // SAFETY: the call fills in the one value it is given.
    assert_ne!(unsafe { QueryUnbiasedInterruptTime(&mut time) }, 0);
    Duration::from_nanos(time * 100)
}

#[cfg(unix)]
fn awake() -> Duration {
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_UPTIME_RAW;
    #[cfg(not(target_os = "macos"))]
    let clock = libc::CLOCK_MONOTONIC;
    // SAFETY: a plain structure of numbers, which the call fills in.
    unsafe {
        let mut time: libc::timespec = std::mem::zeroed();
        assert_eq!(libc::clock_gettime(clock, &mut time), 0);
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }
}

#[test]
fn fr2_the_time_a_guest_has_is_the_time_the_computer_was_awake() {
    let before = awake();
    let read = now();
    let after = awake();
    assert!(
        (before..=after).contains(&read),
        "{read:?} is on another clock than {before:?} to {after:?}"
    );
    std::thread::sleep(Duration::from_millis(20));
    let passed = now() - read;
    assert!(passed >= Duration::from_millis(10), "{passed:?}");
}
