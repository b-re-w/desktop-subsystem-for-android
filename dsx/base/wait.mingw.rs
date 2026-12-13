//! Timed waits on Windows kernel objects that never end before their deadline, and the event
//! such a wait is often made on.

use std::io;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
use windows_sys::Win32::System::Threading::CreateEventW;

use crate::user::OwnedHandle;

/// A new unnamed, manual-reset event that is not set.
pub fn new_event() -> io::Result<OwnedHandle> {
    // SAFETY: an unnamed, manual-reset, initially unset event.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(OwnedHandle(event))
}

/// A wait's time in whole milliseconds, rounded up so a short wait never becomes a zero one
/// that returns before its time; `INFINITE` when there is no limit.
pub fn wait_millis(timeout: Option<Duration>) -> u32 {
    match timeout {
        None => u32::MAX,
        Some(timeout) => {
            let millis = timeout.as_nanos().div_ceil(1_000_000);
            millis.min(u32::MAX as u128 - 1) as u32
        }
    }
}

/// The deadline `timeout` from now: `None` (no deadline) when there is no timeout, or when it
/// is too far away for the clock to hold ([`Duration::MAX`], say).
pub fn deadline_after(timeout: Option<Duration>) -> Option<Instant> {
    timeout.and_then(|timeout| Instant::now().checked_add(timeout))
}

/// Runs `wait`, one Windows wait given its time in milliseconds (`INFINITE` when `deadline` is
/// `None`), until it returns something other than `WAIT_TIMEOUT`, or `deadline` has passed on
/// the clock [`Instant`] reads. Returns what the last wait returned, so `WAIT_TIMEOUT` only
/// once the deadline has passed. Every timed wait of the Windows host goes through it.
///
/// Windows ends a timed wait on its clock tick (15.6 ms by default), counted from the tick
/// before the wait began, so a wait given the time left can end up to a tick before a deadline
/// set by `Instant`. Rounding the milliseconds up does not cover that. Taking that return as
/// the deadline would answer "nothing came" while the object may still come in time, so the
/// rest is waited for on the same objects. Nothing else wakes it: each turn sleeps in the OS
/// wait until its objects or the time left, so only they, or the deadline, end it.
pub fn wait_until_deadline(deadline: Option<Instant>, wait: impl FnMut(u32) -> u32) -> u32 {
    wait_until_deadline_for(deadline, wait, |woke| *woke == WAIT_TIMEOUT)
}

/// [`wait_until_deadline`], for a Windows wait whose result says it ran out of time in its own
/// way (`timed_out`), such as an HCS operation's `HCS_E_OPERATION_TIMEOUT`.
pub fn wait_until_deadline_for<T>(
    deadline: Option<Instant>,
    mut wait: impl FnMut(u32) -> T,
    timed_out: impl Fn(&T) -> bool,
) -> T {
    loop {
        let left = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
        let woke = wait(wait_millis(left));
        if !timed_out(&woke) || !deadline.is_some_and(|deadline| Instant::now() < deadline) {
            return woke;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    /// Deadlines from under a millisecond to a few ticks, spread so they fall at every point
    /// of the system's clock tick: a wait that ends on the tick before its deadline shows up
    /// in some of them.
    fn short_deadlines() -> impl Iterator<Item = Duration> {
        (0..120u64).map(|i| Duration::from_micros(300 + (i * 7_919) % 40_000))
    }

    #[test]
    fn nfr3_a_timed_wait_on_an_object_never_ends_before_its_deadline() {
        let never = new_event().unwrap();
        for timeout in short_deadlines() {
            let deadline = Instant::now() + timeout;
            let woke = wait_until_deadline(Some(deadline), |millis| {
                // SAFETY: an event this test owns and never sets.
                unsafe { WaitForSingleObject(never.0, millis) }
            });
            let now = Instant::now();
            assert_eq!(woke, WAIT_TIMEOUT, "only the time can end this wait");
            assert!(
                now >= deadline,
                "a wait of {timeout:?} ended {:?} before its deadline",
                deadline - now
            );
        }
    }
}
