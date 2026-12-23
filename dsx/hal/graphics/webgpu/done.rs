//! Waiting for something that happens once, and for something that changes.

use std::future::{poll_fn, Future};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

#[derive(Debug, Default)]
struct State {
    /// How often it has happened.
    count: u64,
    wakers: Vec<Waker>,
}

/// What a task waits for and whoever knows wakes it with. The GPU's answers come through
/// callbacks that may run on any thread outside a browser.
#[derive(Debug, Clone, Default)]
pub struct Signal(Arc<Mutex<State>>);

impl Signal {
    pub fn new() -> Signal {
        Signal::default()
    }

    /// One that has happened already.
    pub fn happened() -> Signal {
        let signal = Signal::new();
        signal.fire();
        signal
    }

    pub fn fire(&self) {
        let wakers = {
            let mut state = self.0.lock().expect("nothing panics while it is held");
            state.count += 1;
            std::mem::take(&mut state.wakers)
        };
        for waker in wakers {
            waker.wake();
        }
    }

    pub fn count(&self) -> u64 {
        self.0
            .lock()
            .expect("nothing panics while it is held")
            .count
    }

    pub fn is_done(&self) -> bool {
        self.count() > 0
    }

    /// Waits until it has happened more than `seen` times.
    pub fn past(&self, seen: u64) -> impl Future<Output = u64> + 'static {
        let state = self.0.clone();
        poll_fn(move |context| {
            let mut state = state.lock().expect("nothing panics while it is held");
            if state.count > seen {
                return Poll::Ready(state.count);
            }
            if !state.wakers.iter().any(|w| w.will_wake(context.waker())) {
                state.wakers.push(context.waker().clone());
            }
            Poll::Pending
        })
    }

    /// Waits until it has happened at all.
    pub async fn done(&self) {
        self.past(0).await;
    }
}

/// Waits until `is_over`, asking again whenever one of `signals` happens.
pub async fn until(signals: &[Signal], is_over: impl Fn() -> bool) {
    loop {
        let mut next: Vec<_> = signals
            .iter()
            .map(|one| Box::pin(one.past(one.count())))
            .collect();
        if is_over() {
            return;
        }
        poll_fn(|context| {
            let mut came = false;
            for one in &mut next {
                came |= one.as_mut().poll(context).is_ready();
            }
            if came {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

/// Waits for the first of two.
pub async fn either<T>(a: impl Future<Output = T>, b: impl Future<Output = T>) -> T {
    let (mut a, mut b) = (std::pin::pin!(a), std::pin::pin!(b));
    poll_fn(|context| match a.as_mut().poll(context) {
        Poll::Ready(value) => Poll::Ready(value),
        Poll::Pending => b.as_mut().poll(context),
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Context;

    #[test]
    fn fr50_a_wait_ends_when_what_it_waits_for_happens() {
        let signal = Signal::new();
        let mut wait = std::pin::pin!(signal.done());
        let mut context = Context::from_waker(Waker::noop());
        assert!(wait.as_mut().poll(&mut context).is_pending());
        signal.fire();
        assert!(wait.as_mut().poll(&mut context).is_ready());
        assert!(signal.is_done());
    }
}
