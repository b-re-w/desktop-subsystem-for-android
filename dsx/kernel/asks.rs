//! Where the kernel's code in a program's compartment asks for its processor's next timer interrupt.
//!
//! A call of the host's leaves the compartment. Most times that a processor asks for lie after the one
//! that the timer's thread ([`crate::time`]) sleeps until anyway, so the kernel writes the time into its
//! memory, where that thread finds it as it wakes. Only for an earlier one does it call the host.
//!
//! Neither misses the other: the kernel writes its word and then reads how long the thread sleeps, and
//! the thread writes how long it sleeps and then reads the words. While the thread is awake that is 0,
//! and nobody calls.
//!
//! A processor that computes takes its tick in the compartment too, and asks there for the next one, which
//! may be before anything the thread would sleep until. So after a time that found the processor in a
//! program the thread sleeps no longer than to the next tick ([`TICK`]). It does so once for each time
//! that goes off.
//!
//! The times are the processor's counter's, which both sides read and which the kernel's own clock, that
//! is set right now and then, does not move. After a sleep of the computer the counter may stand
//! elsewhere. What was asked for before it is due at once then: the kernel looks what the time is, and
//! asks again.

use crate::spaces::Counter;
use crate::time::Words;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The first processor's word. How long the thread sleeps is the first of all, with a cache line of its
/// own.
pub(crate) const FIRST: usize = 8;
/// The word that says how long the kernel's tick is, in nanoseconds.
pub(crate) const TICK: usize = 1;
/// In a processor's word: it wants no interrupt. 0 says that it asked for nothing since the last look.
pub(crate) const NONE: u64 = 1;

/// What a processor asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Nothing,
    After(Duration),
}

pub(crate) struct Asks {
    words: Words,
    counter: Counter,
    /// How long the computer had slept at the last look.
    slept: AtomicU64,
}

impl Asks {
    /// `words` are [`FIRST`] and one for each processor.
    pub(crate) fn new(words: Words, counter: Counter) -> Self {
        let slept = AtomicU64::new((counter.slept)());
        // Until its first look the timer's thread is awake.
        words[0].store(0, Ordering::SeqCst);
        Self {
            words,
            counter,
            slept,
        }
    }

    pub(crate) fn words(&self) -> *const AtomicU64 {
        self.words.as_ptr()
    }

    #[cfg(test)]
    pub(crate) fn word(&self, at: usize) -> &AtomicU64 {
        &self.words[at]
    }

    /// How long the kernel's tick is, once it said a time that can be one.
    pub(crate) fn tick(&self) -> Option<Duration> {
        let tick = Duration::from_nanos(self.words[TICK].load(Ordering::Relaxed));
        (Duration::from_millis(1)..=Duration::from_millis(10))
            .contains(&tick)
            .then_some(tick)
    }

    /// `processor` asks by a call now.
    pub(crate) fn forget(&self, processor: usize) {
        if let Some(word) = self.words.get(FIRST + processor) {
            word.store(0, Ordering::SeqCst);
        }
    }

    /// The timer's thread is awake: tells `asked` what each processor asked for since the last look.
    pub(crate) fn take(&self, mut asked: impl FnMut(usize, Ask)) {
        self.words[0].store(0, Ordering::SeqCst);
        let slept = (self.counter.slept)();
        let elsewhere = self.slept.swap(slept, Ordering::Relaxed) != slept;
        let now = (self.counter.now)();
        for (processor, word) in self.words[FIRST..].iter().enumerate() {
            match word.swap(0, Ordering::SeqCst) {
                0 => {}
                NONE => asked(processor, Ask::Nothing),
                _ if elsewhere => asked(processor, Ask::After(Duration::ZERO)),
                due => {
                    // It is a time, whatever a word says.
                    let left = u128::from(due.saturating_sub(now)) * 1_000_000_000;
                    let left = left / u128::from(self.counter.frequency.max(1));
                    let left = Duration::from_nanos(left.min(LONGEST) as u64);
                    asked(processor, Ask::After(left));
                }
            }
        }
    }

    /// The timer's thread is to sleep for `time`, or for good. `false` when a processor asked for an
    /// earlier time meanwhile, and the thread has to look again.
    pub(crate) fn sleeps(&self, time: Option<Duration>) -> bool {
        let looks = time.map_or(u64::MAX, |time| {
            let counts = time.as_nanos() * u128::from(self.counter.frequency) / 1_000_000_000;
            (self.counter.now)().saturating_add(counts.try_into().unwrap_or(u64::MAX))
        });
        self.words[0].store(looks, Ordering::SeqCst);
        !(self.words[FIRST..].iter()).any(|word| {
            let due = word.load(Ordering::SeqCst);
            due > NONE && due < looks
        })
    }
}

/// The longest time that is slept for, in nanoseconds: an hour, after which the thread fires and the
/// kernel asks again. The kernel asks for none that is longer.
const LONGEST: u128 = 3_600_000_000_000;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use dsx_memory::Pool;
    use std::sync::{Arc, OnceLock};
    use std::time::Instant;

    /// A counter of nanoseconds.
    pub(crate) fn counter() -> Counter {
        Counter {
            frequency: 1_000_000_000,
            slack: 0,
            epoch: || 1,
            slept: || 0,
            now: || {
                static BEGAN: OnceLock<Instant> = OnceLock::new();
                1_000_000 + BEGAN.get_or_init(Instant::now).elapsed().as_nanos() as u64
            },
        }
    }

    fn asks(counter: Counter) -> Asks {
        let memory = Arc::new(Pool::create(dsx_memory::VIEW).unwrap());
        let words = Words::first_in(&memory, 0..memory.len(), FIRST + 3).unwrap();
        Asks::new(words, counter)
    }

    fn taken(asks: &Asks) -> Vec<(usize, Ask)> {
        let mut all = Vec::new();
        asks.take(|processor, ask| all.push((processor, ask)));
        all
    }

    #[test]
    fn x_nfr2_the_timers_thread_takes_each_word_once() {
        // Two counts are a nanosecond.
        let asks = asks(Counter {
            frequency: 2_000_000_000,
            now: || 5_000,
            ..counter()
        });
        assert_eq!(taken(&asks), []);
        asks.words[FIRST].store(NONE, Ordering::SeqCst);
        asks.words[FIRST + 1].store(9_000, Ordering::SeqCst);
        asks.words[FIRST + 2].store(4_000, Ordering::SeqCst);
        assert_eq!(
            taken(&asks),
            [
                (0, Ask::Nothing),
                (1, Ask::After(Duration::from_nanos(2_000))),
                (2, Ask::After(Duration::ZERO)),
            ]
        );
        assert_eq!(taken(&asks), []);
        // The processor called the host after it.
        asks.words[FIRST + 1].store(9_000, Ordering::SeqCst);
        asks.forget(1);
        assert_eq!(taken(&asks), []);
    }

    #[test]
    fn x_nfr2_the_timers_thread_does_not_sleep_past_a_word() {
        let asks = asks(Counter {
            now: || 5_000,
            ..counter()
        });
        assert!(asks.sleeps(Some(Duration::from_nanos(1_000))));
        assert_eq!(asks.words[0].load(Ordering::SeqCst), 6_000);
        // A later time waits for the next look, and so does one that is taken back.
        asks.words[FIRST].store(6_000, Ordering::SeqCst);
        asks.words[FIRST + 1].store(NONE, Ordering::SeqCst);
        assert!(asks.sleeps(Some(Duration::from_nanos(1_000))));
        assert!(!asks.sleeps(Some(Duration::from_nanos(1_001))));
        assert!(!asks.sleeps(None));
        taken(&asks);
        assert_eq!(asks.words[0].load(Ordering::SeqCst), 0, "it is awake");
        assert!(asks.sleeps(None));
        assert_eq!(asks.words[0].load(Ordering::SeqCst), u64::MAX);
    }

    #[test]
    fn x_nfr2_what_was_asked_for_before_the_computer_slept_is_due_at_once() {
        static SLEPT: AtomicU64 = AtomicU64::new(0);
        let asks = asks(Counter {
            now: || 5_000,
            slept: || SLEPT.load(Ordering::SeqCst),
            ..counter()
        });
        asks.words[FIRST].store(900_000, Ordering::SeqCst);
        SLEPT.store(7, Ordering::SeqCst);
        assert_eq!(taken(&asks), [(0, Ask::After(Duration::ZERO))]);
        asks.words[FIRST].store(6_000, Ordering::SeqCst);
        let after = Ask::After(Duration::from_nanos(1_000));
        assert_eq!(taken(&asks), [(0, after)]);
    }
}
