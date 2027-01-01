//! How long the threads of a guest process wait before it gives up its compartment.
//!
//! A compartment is a few MiB of the computer's memory that no process counts as its own, and about 10 ms of a
//! processor to make again. While the user works with the guest a process keeps it for [`LONG`]: it is not to be late
//! for what they do next. While the guest rests nobody waits for it, and what stands then is mostly that of
//! processes which wake now and then for a moment and would keep it for as long after each.
//!
//! Such a process gives it up [`SOON`], but only if its last pause was as long as [`LONG`]. One that woke earlier
//! keeps it for as long as ever until it pauses for that long again, so a process makes its compartment again at most
//! twice for each pause of [`LONG`], and one that wakes at even times no more often than it would otherwise.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long all threads wait before the process gives up its compartment. It maps only the pieces of the pool it
/// was given, which cost the host page tables for those pieces alone, and keeps them. A process that works every few
/// seconds keeps it. That a wait is a long one is nothing that happens: only the time says it, so the wait itself
/// ends once for this, and then goes on for as long as it takes.
pub const LONG: Duration = Duration::from_secs(30);

/// The same while the guest rests. What one wake of a process has several of its threads do comes within this.
pub const SOON: Duration = Duration::from_secs(2);

/// Whether the guest rests, as far as the process knows.
#[derive(Default)]
pub struct Pauses(AtomicBool);

impl Pauses {
    /// The guest came to rest.
    pub fn rests(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// The user works with the guest again. A process that nobody works with may not hear of it, and is not waited
    /// for.
    pub fn is_worked_with(&self) {
        self.0.store(false, Ordering::Relaxed);
    }

    /// How long a wait that begins now may take before the process is asked to give up its compartment, where `last`
    /// says how long its last pause was.
    pub fn until_given_up(&self, last: impl FnOnce() -> Duration) -> Duration {
        match self.0.load(Ordering::Relaxed) && last() >= LONG {
            true => SOON,
            false => LONG,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_nfr5_a_compartment_goes_soon_only_while_the_guest_rests() {
        let pauses = Pauses::default();
        assert_eq!(pauses.until_given_up(|| Duration::MAX), LONG);
        pauses.rests();
        assert_eq!(pauses.until_given_up(|| Duration::MAX), SOON);
        pauses.is_worked_with();
        assert_eq!(pauses.until_given_up(|| Duration::MAX), LONG);
    }

    /// Goes through the wakes of a process, `every` so often, and counts how often its compartment is made again and
    /// how long it stands.
    fn wakes(every: Duration, times: u32, rests: bool) -> (u32, Duration) {
        let pauses = Pauses::default();
        if rests {
            pauses.rests();
        }
        let (mut last, mut made, mut stood) = (Duration::MAX, 0, Duration::ZERO);
        for _ in 0..times {
            let until = pauses.until_given_up(|| last);
            stood += until.min(every);
            if until <= every {
                made += 1;
                last = every;
            }
        }
        (made, stood)
    }

    #[test]
    fn x_nfr5_a_process_that_wakes_often_makes_its_compartment_no_more_often_than_before() {
        for seconds in [1, 3, 10, 29, 30, 31, 60, 600] {
            let every = Duration::from_secs(seconds);
            let (before, _) = wakes(every, 20, false);
            let (now, stood) = wakes(every, 20, true);
            // The first time nothing is known of it.
            assert!(now <= before + 1, "every {every:?}: {now} and not {before}");
            if every >= LONG {
                assert_eq!(stood, 20 * SOON, "every {every:?}");
            }
        }
    }
}
