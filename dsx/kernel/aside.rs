//! What the kernel has the host do while its task sleeps, on a thread that is none of its processors.
//!
//! A processor that waits in the host takes no interrupts, and whoever wants a word of every processor waits with
//! it. So a call that may take long is made here.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, PoisonError};

#[cfg_attr(windows, path = "aside.mingw.rs")]
#[cfg_attr(not(windows), path = "aside.posix.rs")]
mod host;

/// What is to be done.
pub(crate) type Work = Box<dyn FnOnce() + Send>;

/// How much is under way.
static GOING: Mutex<usize> = Mutex::new(0);
static LESS: Condvar = Condvar::new();

/// What is still to be done of [`owes`].
static OWED: Mutex<VecDeque<Work>> = Mutex::new(VecDeque::new());

/// Counts one that is under way, until it is done or was not begun.
struct Going;

impl Going {
    fn new() -> Self {
        *GOING.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Self
    }
}

impl Drop for Going {
    fn drop(&mut self) {
        *GOING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        LESS.notify_all();
    }
}

/// Has `work` done on another thread, and waits for nothing. Where the host has none, it is done before this
/// returns.
pub(crate) fn does(work: impl FnOnce() + Send + 'static) {
    let going = Going::new();
    let work: Work = Box::new(move || {
        pay();
        work();
        drop(going);
    });
    if let Err(work) = host::give(work) {
        work();
    }
}

/// Has `work` done on another thread, and waits for nothing. Never on this one: the caller may have a lock that
/// `work` waits for. Where the host has no thread for it now, it is done before whatever is done aside next
/// ([`does`]), which the kernel asks for each time it gives memory back.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn owes(work: impl FnOnce() + Send + 'static) {
    owes_with(work, host::give);
}

fn owes_with(work: impl FnOnce() + Send + 'static, give: impl FnOnce(Work) -> Result<(), Work>) {
    let going = Going::new();
    let work: Work = Box::new(move || {
        work();
        drop(going);
    });
    (OWED.lock().unwrap_or_else(PoisonError::into_inner)).push_back(work);
    let _ = give(Box::new(pay));
}

/// Does what is owed, by whoever comes first.
fn pay() {
    loop {
        let next = (OWED.lock().unwrap_or_else(PoisonError::into_inner)).pop_front();
        match next {
            Some(work) => work(),
            None => return,
        }
    }
}

/// Waits until all is done. What is under way uses what the kernel's end takes away.
pub(crate) fn over() {
    pay();
    let going = GOING.lock().unwrap_or_else(PoisonError::into_inner);
    drop(
        LESS.wait_while(going, |going| *going > 0)
            .unwrap_or_else(PoisonError::into_inner),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn x_nfr5_what_is_owed_is_never_done_by_who_asks_and_is_done_all_the_same() {
        let lock = std::sync::Arc::new(Mutex::new(0));
        let (theirs, held) = (lock.clone(), lock.lock().unwrap());
        // The host has no thread. The caller has the lock that the work waits for.
        owes_with(move || *theirs.lock().unwrap() += 1, Err);
        assert_eq!(*held, 0);
        drop(held);
        let (done, is_done) = channel();
        does(move || done.send(()).unwrap());
        is_done.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(*lock.lock().unwrap(), 1, "it comes before the next");
    }

    #[test]
    fn nfr4_what_is_done_aside_is_waited_for_by_nobody_but_the_end() {
        let (go_on, goes_on) = channel::<()>();
        let (done, is_done) = channel();
        let caller = std::thread::current().id();
        does(move || {
            // Nobody waits for this one meanwhile, or this never comes.
            goes_on.recv().unwrap();
            done.send(std::thread::current().id()).unwrap();
        });
        go_on.send(()).unwrap();
        over();
        assert_ne!(is_done.recv_timeout(Duration::ZERO).unwrap(), caller);
    }
}
