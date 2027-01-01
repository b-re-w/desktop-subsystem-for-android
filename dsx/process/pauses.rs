//! How long the threads of a guest process wait before it gives up its compartment.
//!
//! A compartment is a few MiB of the computer's memory that no process counts as its own, and about 10 ms of a
//! processor to make again. While the user works with the guest a process keeps it for [`LONG`]: it is not to be late
//! for what they do next. While the guest rests nobody waits for it, and what stands then is mostly that of
//! processes which wake now and then for a moment and would keep it for as long after each.
//!
//! Whether the guest rests the kernel's process says, in a word that both share ([`Channel::says_rests`]). So nobody is
//! woken as the user comes back, and a process that sleeps then does not give up any more. A process that
//! somebody may call is never told so where the guest does not say what its processes are to the user: who calls
//! a server is not to wait for it longer than while the user works.
//!
//! Such a process gives it up [`SOON`], but only if its last pause was as long as [`LONG`]. One that woke earlier
//! keeps it for as long as ever until it pauses for that long again, so a process makes its compartment again at most
//! twice for each pause of [`LONG`], and one that wakes at even times no more often than it would otherwise.

//!
//! What such a process touched in its wake goes with the compartment. The host counts a page as in use for as long as
//! a process holds it, and the kernel's process has the memory of those that sleep put away only once, as the guest
//! comes to rest. What each touched after that stayed in use until the guest came to rest the next time: 61 MiB of
//! Android's 55 processes' own, 81 seconds after one rest.

use dsx_syscall::channel::Rests;
#[cfg(doc)]
use dsx_syscall::Channel;
use std::time::Duration;

/// How long all threads wait before the process gives up its compartment. It maps only the pieces of the pool it
/// was given, which cost the host page tables for those pieces alone, and keeps them. A process that works every few
/// seconds keeps it. That a wait is a long one is nothing that happens: only the time says it, so the wait itself
/// ends once for this, and then goes on for as long as it takes.
pub const LONG: Duration = Duration::from_secs(30);

/// The same while the guest rests. What one wake of a process has several of its threads do comes within this.
pub const SOON: Duration = Duration::from_secs(2);

/// How long a wait that begins now may take before the process is asked to give up its compartment, where the kernel's
/// process `says` what it gives up, and `last` says how long its last pause was.
pub fn until_given_up(says: Rests, last: impl FnOnce() -> Duration) -> Duration {
    match says != Rests::Not && last() >= LONG {
        true => SOON,
        false => LONG,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_nfr5_a_compartment_goes_soon_only_while_the_guest_rests() {
        assert_eq!(until_given_up(Rests::Not, || Duration::MAX), LONG);
        for says in [Rests::Compartment, Rests::Memory] {
            assert_eq!(until_given_up(says, || Duration::MAX), SOON);
            assert_eq!(until_given_up(says, || LONG), SOON);
            assert_eq!(until_given_up(says, || LONG - SOON), LONG);
        }
    }

    /// Goes through the wakes of a process, `every` so often, and counts how often its compartment is made again and
    /// how long it stands.
    fn wakes(every: Duration, times: u32, rests: bool) -> (u32, Duration) {
        let says = if rests { Rests::Memory } else { Rests::Not };
        let (mut last, mut made, mut stood) = (Duration::MAX, 0, Duration::ZERO);
        for _ in 0..times {
            let until = until_given_up(says, || last);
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
