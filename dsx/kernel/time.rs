//! The clock, the timer and the waiting that the host gives the kernel.
//!
//! The kernel has no hardware timer. Each of its processors asks the host to raise an
//! interrupt once, some nanoseconds from now, and until then nothing ticks: a thread of the
//! host process sleeps until the first moment any processor asked for, or until one asks for
//! another. An interrupt is a bit in the processor's own word, which the kernel reads when the
//! processor takes interrupts. A processor with nothing to run waits here for a bit of its
//! word to be set, so an idle kernel costs the host no processor time.
//!
//! The kernel's clock is the host's monotonic clock as the host keeps it (`host::monotonic`):
//! where a guest process reads the host's clock itself, as on Linux, both read the same.
//!
//! A processor of the kernel is a thread of the host process. Which one a thread is, is the
//! thread's own ([`processor`]); the kernel's first processor is the thread that enters it.
//!
//! The timer goes off on time, not on the host's next clock tick: the guest's ticks, its time
//! slices, its sleeps and every timer of its apps are this one timer. How the timer's thread
//! sleeps until a time is the host's (`host::Alarm`), since a host's ordinary timed wait may
//! end only on its clock's tick.

use std::cell::Cell;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg_attr(windows, path = "time.mingw.rs")]
#[cfg_attr(unix, path = "time.posix.rs")]
mod host;

/// The timer the kernel asked for ran out.
const INTERRUPT_TIMER: u64 = 1;

thread_local! {
    /// The processor of the kernel this host thread is. 0 until it is told otherwise.
    static PROCESSOR: Cell<usize> = const { Cell::new(0) };
}

/// The processor of the kernel the calling host thread is.
pub(crate) fn processor() -> usize {
    PROCESSOR.with(Cell::get)
}

/// Makes the calling host thread the kernel's processor `processor`, before it enters.
pub(crate) fn set_processor(processor: usize) {
    PROCESSOR.with(|own| own.set(processor));
}

struct Asked {
    /// When each processor's timer runs out, if it asked for one.
    due: Box<[Option<Instant>]>,
    /// When the timer's thread looks at `due` again by itself. `None` when it does not, until it is
    /// rung.
    looks: Option<Instant>,
    /// The kernel is gone and the timer's thread ends.
    over: bool,
}

impl Asked {
    /// `processor` asks for `due`. Whether the timer's thread has to be rung for it.
    fn ask(&mut self, processor: usize, due: Option<Instant>) -> bool {
        self.due[processor] = due;
        due.is_some_and(|due| self.looks.is_none_or(|looks| due < looks))
    }
}

pub(crate) struct Shared {
    /// The interrupts that wait for each processor, one word each, side by side for the
    /// kernel to find its own by number. Set under `asked`, so that a waiting processor
    /// never misses one; taken by the kernel without it.
    pending: Box<[AtomicU64]>,
    asked: Mutex<Asked>,
    /// What the timer's thread sleeps on: rung when a processor asked for a time before the one it
    /// sleeps until, or the kernel is gone.
    changed: host::Alarm,
    /// An interrupt waits for the processor of the same number.
    raised: Box<[Condvar]>,
}

impl Shared {
    fn asked(&self) -> MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// The processors' words of waiting interrupts, from the first processor's, for the
    /// kernel to read and clear.
    pub(crate) fn pending(&self) -> *const AtomicU64 {
        self.pending.as_ptr()
    }

    /// The word of waiting interrupts of the calling thread's processor.
    pub(crate) fn waiting(&self) -> &AtomicU64 {
        &self.pending[processor()]
    }

    /// How many processors the kernel may have.
    pub(crate) fn processors(&self) -> usize {
        self.pending.len()
    }

    /// Sets `interrupts` in the word of `processor` and brings the processor to them: out of
    /// its idle wait, or out of the code of a guest thread it runs. Nothing for a processor
    /// the kernel does not have.
    pub(crate) fn raise(&self, processor: usize, interrupts: u64) {
        let (Some(pending), Some(raised)) =
            (self.pending.get(processor), self.raised.get(processor))
        else {
            return;
        };
        {
            let _asked = self.asked();
            pending.fetch_or(interrupts, Ordering::AcqRel);
            raised.notify_all();
        }
        crate::start::interrupted(processor);
    }

    /// The host's monotonic clock, in nanoseconds: never going back, and on a host where guest
    /// processes read the host's clock themselves, what they read.
    pub(crate) fn clock(&self) -> u64 {
        host::monotonic()
    }

    /// Asks for the calling thread's processor's timer interrupt `nanoseconds` from now, in
    /// place of what it asked before. 0 asks for none.
    ///
    /// The timer's thread is rung only when it would look too late. Processors ask for another time
    /// with nearly every task they switch to, and most of those times lie after the one it sleeps
    /// until. Nor is it rung for a time that is taken back: it looks once at that time, finds what
    /// is asked for by then, and sleeps on.
    pub(crate) fn timer(&self, nanoseconds: u64) {
        let due = (nanoseconds != 0).then(|| Instant::now() + Duration::from_nanos(nanoseconds));
        if self.asked().ask(processor(), due) {
            self.changed.ring();
        }
    }

    /// Returns when an interrupt waits for the calling thread's processor.
    pub(crate) fn idle(&self) {
        let processor = processor();
        let mut asked = self.asked();
        while self.pending[processor].load(Ordering::Acquire) == 0 {
            asked = self.raised[processor]
                .wait(asked)
                .unwrap_or_else(|held| held.into_inner());
        }
    }

    /// The timer's thread: sleeps until the first time a processor asked for, raises that
    /// processor's interrupt, and sleeps until the next.
    fn keep_time(&self) {
        let mut asked = self.asked();
        while !asked.over {
            let first = asked
                .due
                .iter()
                .enumerate()
                .filter_map(|(processor, due)| due.map(|due| (due, processor)))
                .min();
            let Some((due, processor)) = first else {
                asked.looks = None;
                asked = self.changed.wait(asked, &self.asked, None);
                continue;
            };
            if Instant::now() >= due {
                asked.due[processor] = None;
                self.pending[processor].fetch_or(INTERRUPT_TIMER, Ordering::AcqRel);
                self.raised[processor].notify_all();
                // The processor may be waiting for a thread of a guest process whose code
                // runs.
                crate::start::interrupted(processor);
                continue;
            }
            // Said under the lock that every ask is made under: one made before was seen above, and
            // one made after, while this thread is on its way to sleep, rings, which the alarm
            // keeps for the sleep.
            asked.looks = Some(due);
            asked = self.changed.wait(asked, &self.asked, Some(due));
        }
    }
}

/// The kernel's time, for as long as the kernel runs.
pub(crate) struct Time {
    shared: Arc<Shared>,
    keeper: Option<JoinHandle<()>>,
}

impl Time {
    /// The time of a kernel with that many processors.
    pub(crate) fn new(processors: usize) -> io::Result<Time> {
        let shared = Arc::new(Shared {
            pending: (0..processors).map(|_| AtomicU64::new(0)).collect(),
            asked: Mutex::new(Asked {
                due: vec![None; processors].into(),
                looks: None,
                over: false,
            }),
            changed: host::Alarm::new()?,
            raised: (0..processors).map(|_| Condvar::new()).collect(),
        });
        let keeper = std::thread::Builder::new()
            .name("kernel timer".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || shared.keep_time()
            })?;
        Ok(Time {
            shared,
            keeper: Some(keeper),
        })
    }

    pub(crate) fn shared(&self) -> &Shared {
        &self.shared
    }

    /// The same time, for a thread that may outlive this value's borrow.
    pub(crate) fn share(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }
}

impl Drop for Time {
    fn drop(&mut self) {
        self.shared.asked().over = true;
        self.shared.changed.ring();
        if let Some(keeper) = self.keeper.take() {
            let _ = keeper.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr4_the_timers_thread_is_rung_only_for_a_time_before_the_one_it_looks_at() {
        let now = Instant::now();
        let at = |millis| Some(now + Duration::from_millis(millis));
        let mut asked = Asked {
            due: vec![None; 2].into(),
            looks: None,
            over: false,
        };
        // It sleeps for good: any time is news, and none is not.
        assert!(!asked.ask(0, None));
        assert!(asked.ask(0, at(10)));
        asked.looks = at(10);
        assert!(!asked.ask(1, at(20)));
        assert!(!asked.ask(1, at(10)));
        assert!(asked.ask(1, at(5)));
        // One that is taken back, or put off, is found when it looks.
        assert!(!asked.ask(0, None));
        assert!(!asked.ask(0, at(30)));
        assert_eq!(asked.due[..], [at(30), at(5)]);
    }

    /// Waits until the calling thread's processor has its interrupt, and takes it.
    fn interrupted(time: &Time) {
        time.shared().idle();
        assert_eq!(
            time.shared().waiting().swap(0, Ordering::AcqRel),
            INTERRUPT_TIMER
        );
    }

    #[test]
    fn nfr4_a_time_goes_off_whatever_was_asked_or_taken_back_before_it() {
        let time = Time::new(2).unwrap();
        // The other processor's time keeps the timer's thread asleep for long.
        set_processor(0);
        time.shared().timer(60_000_000_000);
        set_processor(1);
        // Asked in a row, each at a moment of its own on the timer's thread's way to its sleep.
        for round in 0..300u64 {
            let began = Instant::now();
            // Taken back, or put off, before it goes off, and then an earlier one.
            time.shared().timer(40_000_000_000);
            if round % 3 == 0 {
                time.shared().timer(0);
            }
            let soon = 50_000 + round * 1_000;
            time.shared().timer(soon);
            interrupted(&time);
            assert!(began.elapsed() >= Duration::from_nanos(soon));
            assert!(
                began.elapsed() < Duration::from_secs(20),
                "it never went off"
            );
        }
        // A time that was taken back goes off for nobody, and the one after it does.
        time.shared().timer(5_000_000);
        time.shared().timer(0);
        // Should this thread have been held up, it went off before that.
        time.shared().waiting().store(0, Ordering::Release);
        time.shared().timer(30_000_000);
        let began = Instant::now();
        interrupted(&time);
        assert!(began.elapsed() >= Duration::from_millis(25));
        set_processor(0);
    }
}
