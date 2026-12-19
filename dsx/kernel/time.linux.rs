//! The host's clock on Linux: its monotonic clock, `CLOCK_MONOTONIC`, read as it is.
//!
//! On a Linux host a guest process reads that clock without the guest's kernel (the call
//! passes), so the kernel's clock is that same clock: the two never disagree.
//!
//! The timer's wait on Linux is a condition variable's: the standard library's waits on a futex
//! with a deadline in nanoseconds, which the host's kernel keeps with a high-resolution timer
//! (late by the thread's timer slack at most, 50 µs by default).

use std::io;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Instant;

/// What the kernel's timer thread sleeps on until the first time a processor asked for, or
/// until a processor asks for another.
pub(super) struct Alarm {
    rung: Condvar,
}

impl Alarm {
    pub(super) fn new() -> io::Result<Alarm> {
        Ok(Alarm {
            rung: Condvar::new(),
        })
    }

    /// Wakes the timer thread: a processor asked for another time, or the kernel is gone. The
    /// change it tells of was made under the lock the timer thread waits with, so a timer thread
    /// that has not begun to wait yet finds it.
    pub(super) fn ring(&self) {
        self.rung.notify_one();
    }

    /// Lets go of `held`, sleeps until `until` (with none, for good) or until [`ring`], and
    /// takes the lock again. It may also return earlier; the caller looks at the time again.
    ///
    /// [`ring`]: Alarm::ring
    pub(super) fn wait<'a, T>(
        &self,
        held: MutexGuard<'a, T>,
        _lock: &'a Mutex<T>,
        until: Option<Instant>,
    ) -> MutexGuard<'a, T> {
        match until {
            None => self
                .rung
                .wait(held)
                .unwrap_or_else(|held| held.into_inner()),
            Some(until) => {
                let left = until.saturating_duration_since(Instant::now());
                match self.rung.wait_timeout(held, left) {
                    Ok((held, _)) => held,
                    Err(held) => held.into_inner().0,
                }
            }
        }
    }
}

/// The host's monotonic clock, in nanoseconds.
pub(super) fn monotonic() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a whole timespec of this frame's; the clock always exists.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

#[cfg(test)]
mod tests {
    use super::monotonic;

    fn host_monotonic() -> u64 {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: as in `monotonic`.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
    }

    #[test]
    fn fr49_the_kernels_clock_reads_what_a_guest_process_reads_from_the_host() {
        // A reading of the host's clock that a guest process makes itself, the kernel's, and the
        // host's again: the kernel's lies between them, as one clock's readings do.
        for _ in 0..1000 {
            let before = host_monotonic();
            let kernel = monotonic();
            let after = host_monotonic();
            assert!(
                before <= kernel && kernel <= after,
                "{before} {kernel} {after}"
            );
        }
    }
}
