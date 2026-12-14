//! The clock, the timer and the waiting that the host gives the kernel.
//!
//! The kernel has no hardware timer. It asks the host to raise an interrupt once, some
//! nanoseconds from now, and until then nothing ticks: a thread of the host process sleeps
//! until that moment or until the kernel asks for another. An interrupt is a bit in a word the
//! kernel reads when it takes interrupts. A kernel with nothing to run waits here for a bit to
//! be set, so an idle kernel costs the host no processor time.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The timer the kernel asked for ran out.
const INTERRUPT_TIMER: u64 = 1;

struct Asked {
    /// When the timer runs out, if the kernel asked for one.
    due: Option<Instant>,
    /// The kernel is gone and the timer's thread ends.
    over: bool,
}

pub(crate) struct Shared {
    start: Instant,
    /// The interrupts that wait for the kernel. Set under `asked`, so that a waiting kernel
    /// never misses one; taken by the kernel without it.
    pending: AtomicU64,
    asked: Mutex<Asked>,
    /// The kernel asked for another time, or is gone.
    changed: Condvar,
    /// An interrupt waits.
    raised: Condvar,
}

impl Shared {
    fn asked(&self) -> MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// The word of waiting interrupts, for the kernel to read and clear.
    pub(crate) fn pending(&self) -> *const AtomicU64 {
        &self.pending
    }

    /// Nanoseconds since the kernel's clock began.
    pub(crate) fn clock(&self) -> u64 {
        self.start.elapsed().as_nanos() as u64
    }

    /// Asks for the timer interrupt `nanoseconds` from now, in place of what was asked
    /// before. 0 asks for none.
    pub(crate) fn timer(&self, nanoseconds: u64) {
        let due = (nanoseconds != 0).then(|| Instant::now() + Duration::from_nanos(nanoseconds));
        self.asked().due = due;
        self.changed.notify_one();
    }

    /// Returns when an interrupt waits.
    pub(crate) fn idle(&self) {
        let mut asked = self.asked();
        while self.pending.load(Ordering::Acquire) == 0 {
            asked = self
                .raised
                .wait(asked)
                .unwrap_or_else(|held| held.into_inner());
        }
    }

    /// The timer's thread: sleeps until the time asked for, raises the interrupt, and sleeps
    /// until it is asked again.
    fn keep_time(&self) {
        let mut asked = self.asked();
        while !asked.over {
            let Some(due) = asked.due else {
                asked = self
                    .changed
                    .wait(asked)
                    .unwrap_or_else(|held| held.into_inner());
                continue;
            };
            let now = Instant::now();
            if now >= due {
                asked.due = None;
                self.pending.fetch_or(INTERRUPT_TIMER, Ordering::AcqRel);
                self.raised.notify_all();
                // The kernel may be waiting for a thread of a guest process whose code runs.
                crate::start::interrupted();
                continue;
            }
            asked = match self.changed.wait_timeout(asked, due - now) {
                Ok((asked, _)) => asked,
                Err(held) => held.into_inner().0,
            };
        }
    }
}

/// The kernel's time, for as long as the kernel runs.
pub(crate) struct Time {
    shared: Arc<Shared>,
    keeper: Option<JoinHandle<()>>,
}

impl Time {
    pub(crate) fn new() -> io::Result<Time> {
        let shared = Arc::new(Shared {
            start: Instant::now(),
            pending: AtomicU64::new(0),
            asked: Mutex::new(Asked {
                due: None,
                over: false,
            }),
            changed: Condvar::new(),
            raised: Condvar::new(),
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
}

impl Drop for Time {
    fn drop(&mut self) {
        self.shared.asked().over = true;
        self.shared.changed.notify_one();
        if let Some(keeper) = self.keeper.take() {
            let _ = keeper.join();
        }
    }
}
