//! The processor's counter as the kernel's clock, and the computer's sleep.
//!
//! Where the programs of a guest read the very counter this process does ([`Counter`]), the
//! kernel keeps the time with it. A computer's sleep ends that: the counter may start again, and
//! that of a guest process may stand elsewhere then. So before the computer sleeps, the kernel is
//! told and goes over to the host's clock, and the sleep waits until it did. After the sleep it
//! is told again, and takes the counter up as another one ([`Counter::epoch`]). An epoch that was
//! there before is not taken: a processor nobody looked at since then may still say it. The kernel
//! then keeps to the host's clock until the next sleep.

use crate::spaces::Counter;
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

#[cfg_attr(windows, path = "counter.mingw.rs")]
#[cfg_attr(unix, path = "counter.posix.rs")]
mod host;

/// In what the kernel is told: the computer goes to sleep, and the counter is not to be used.
/// `HOSTED_COUNTER_RESTS` in the kernel's `asm/host.h`.
const RESTS: u64 = 1 << 32;

/// How long the computer's sleep waits for the kernel. It answers from its next interrupt, and
/// Windows gives a program two seconds.
#[cfg_attr(unix, allow(dead_code))]
const PATIENCE: Duration = Duration::from_millis(1500);

#[derive(Default)]
struct State {
    /// The computer goes to sleep, or sleeps.
    rests: bool,
    /// The kernel said that it left the counter for it.
    left: bool,
    /// How long the computer had slept when `epochs` was last looked at.
    slept: u64,
    /// The epochs there were, and whether the one now is a new one among them.
    epochs: BTreeSet<u32>,
    new: bool,
}

impl State {
    /// Looks at the epoch of now, if the computer slept since the last time.
    fn look(&mut self, counter: &Counter) {
        let slept = (counter.slept)();
        if self.epochs.is_empty() || slept != self.slept {
            self.slept = slept;
            self.new = self.epochs.insert((counter.epoch)());
        }
    }
}

/// What the host's word of the sleep reaches.
struct Sleep {
    state: Mutex<State>,
    left: Condvar,
    /// Sets the kernel's interrupt for a change.
    tell: Box<dyn Fn() + Send + Sync>,
}

// Only Windows says when the computer sleeps.
#[cfg_attr(unix, allow(dead_code))]
impl Sleep {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// The computer is about to sleep. Returns when the kernel does not use the counter any more.
    fn begins(&self) {
        let mut state = self.state();
        state.rests = true;
        state.left = false;
        drop(state);
        (self.tell)();
        state = self.state();
        let (state, waited) = self
            .left
            .wait_timeout_while(state, PATIENCE, |state| state.rests && !state.left)
            .unwrap_or_else(|held| held.into_inner());
        drop(state);
        if waited.timed_out() {
            eprintln!("the kernel did not leave the processor's counter before the computer slept");
        }
    }

    /// The computer is awake again.
    fn ended(&self) {
        self.state().rests = false;
        self.left.notify_all();
        (self.tell)();
    }
}

/// The counter while a kernel keeps its time with it.
pub(crate) struct Kept {
    counter: Counter,
    sleep: Arc<Sleep>,
    _told: host::Told,
}

impl Kept {
    /// `None` when this host does not tell a program of the computer's sleep: then nobody may
    /// use the counter. `tell` sets the kernel's interrupt.
    pub(crate) fn new(counter: Counter, tell: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let sleep = Arc::new(Sleep {
            state: Mutex::default(),
            left: Condvar::new(),
            tell: Box::new(tell),
        });
        let told = host::Told::new(&sleep)
            .inspect_err(|why| {
                eprintln!("programs ask the kernel for the time: no word of a sleep comes ({why})");
            })
            .ok()?;
        Some(Kept {
            counter,
            sleep,
            _told: told,
        })
    }

    pub(crate) fn counter(&self) -> &Counter {
        &self.counter
    }

    /// Whether the counter may be used, as the kernel's `counter_state` gives it.
    pub(crate) fn state(&self) -> u64 {
        let mut state = self.sleep.state();
        state.look(&self.counter);
        let rests = state.rests || !state.new;
        u64::from((self.counter.epoch)()) | if rests { RESTS } else { 0 }
    }

    /// The kernel left the counter after it saw `state`.
    pub(crate) fn left(&self, state: u64) {
        if state & RESTS != 0 {
            self.sleep.state().left = true;
            self.sleep.left.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

    #[test]
    fn fr49_the_computer_sleeps_once_the_kernel_left_the_counter() {
        static EPOCH: AtomicU32 = AtomicU32::new(7);
        static SLEPT: AtomicU64 = AtomicU64::new(0);
        let counter = Counter {
            frequency: 1_000_000_000,
            slack: 0,
            epoch: || EPOCH.load(Ordering::SeqCst),
            slept: || SLEPT.load(Ordering::SeqCst),
            now: || 0,
        };
        let told = Arc::new(AtomicUsize::new(0));
        let kept = Kept::new(counter, {
            let told = Arc::clone(&told);
            move || {
                told.fetch_add(1, Ordering::SeqCst);
            }
        })
        .expect("a computer's sleep is told to its programs");
        assert_eq!(kept.state(), 7);
        // Nothing to leave: the kernel saw no sleep.
        kept.left(kept.state());

        std::thread::scope(|scope| {
            let sleeps = scope.spawn(|| kept.sleep.begins());
            while told.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
            let state = kept.state();
            assert_eq!(state, 7 | RESTS);
            assert!(!sleeps.is_finished());
            kept.left(state);
            sleeps.join().unwrap();
        });
        EPOCH.store(9, Ordering::SeqCst);
        SLEPT.store(100, Ordering::SeqCst);
        kept.sleep.ended();
        assert_eq!(told.load(Ordering::SeqCst), 2);
        assert_eq!(kept.state(), 9);
        assert_eq!(kept.state(), 9, "it stays until the next sleep");

        // An epoch of before: a processor that nobody looked at since may say it still.
        EPOCH.store(7, Ordering::SeqCst);
        SLEPT.store(200, Ordering::SeqCst);
        assert_eq!(kept.state(), 7 | RESTS);
        EPOCH.store(11, Ordering::SeqCst);
        SLEPT.store(300, Ordering::SeqCst);
        assert_eq!(kept.state(), 11);
    }
}
