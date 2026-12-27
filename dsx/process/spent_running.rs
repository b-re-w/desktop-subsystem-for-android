//! For how much of the time that the kernel works for a guest thread the host gives it a processor,
//! for a kernel made to be tested (the feature `settle-dump`).
//!
//! The kernel's own clock goes on while the host runs something else on the processor, so to the
//! kernel that time is its work. Counted is each stretch from when a guest thread asked until it is
//! answered, on one thread of the host that did nothing for another and waited for nothing between.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[cfg(windows)]
#[path = "spent_running.mingw.rs"]
mod host;
#[cfg(unix)]
#[path = "spent_running.posix.rs"]
mod host;

/// When a guest thread asked: which, how often this processor had waited, and the two clocks.
#[derive(Clone, Copy)]
struct Asked {
    thread: u64,
    idled: u64,
    at: Instant,
    ran: u64,
}

thread_local! {
    static LAST: Cell<Option<Asked>> = const { Cell::new(None) };
}

static TIMES: AtomicU64 = AtomicU64::new(0);
static TOOK: AtomicU64 = AtomicU64::new(0);
static RAN: AtomicU64 = AtomicU64::new(0);

/// The kernel answers `thread` now. What this returns goes when the thread has asked again.
pub fn answers(thread: u64) -> impl Drop {
    let idled = dsx_kernel::start::idled();
    let last = LAST.take();
    if let Some(asked) = last.filter(|asked| (asked.thread, asked.idled) == (thread, idled)) {
        TIMES.fetch_add(1, Ordering::Relaxed);
        TOOK.fetch_add(asked.at.elapsed().as_nanos() as u64, Ordering::Relaxed);
        RAN.fetch_add(host::ran().saturating_sub(asked.ran), Ordering::Relaxed);
    }
    Asks(thread)
}

struct Asks(u64);

impl Drop for Asks {
    fn drop(&mut self) {
        LAST.set(Some(Asked {
            thread: self.0,
            idled: dsx_kernel::start::idled(),
            at: Instant::now(),
            ran: host::ran(),
        }));
    }
}

/// What was counted since this was asked before, as a line of text.
pub fn said() -> String {
    let [times, took, ran] = [&TIMES, &TOOK, &RAN].map(|sum| sum.swap(0, Ordering::Relaxed));
    let ran = match host::nanoseconds(ran) {
        Some(ran) => format!("{} us of them with a processor", ran / 1000),
        None => "how long with a processor this computer does not say".to_string(),
    };
    format!(
        "spent: the kernel answered {times} requests without a wait in {} us, {ran}\n",
        took / 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn nfr4_only_a_request_answered_with_nothing_between_is_counted() {
        // The kernel of another test in this process may rest meanwhile, and what is counted be asked for:
        // then this is not counted, and it is done once more.
        let counted = (0..100).any(|_| {
            std::thread::spawn(|| {
                drop(answers(1));
                std::thread::sleep(Duration::from_millis(20));
                // The one that asked is answered, and another next.
                drop(answers(1));
                drop(answers(2));
            })
            .join()
            .unwrap();
            // Other tests of this process may count too, so it is at least this one.
            TIMES.load(Ordering::Relaxed) >= 1 && TOOK.load(Ordering::Relaxed) >= 20_000_000
        });
        assert!(counted, "a request that nothing was between is not counted");
        let (took, ran) = (TOOK.load(Ordering::Relaxed), RAN.load(Ordering::Relaxed));
        if let Some(ran) = host::nanoseconds(ran) {
            assert!(ran < took / 2, "{ran} of {took}");
        }
        assert!(said().starts_with("spent: the kernel answered "));
    }
}
