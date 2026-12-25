//! A lock that a thread nobody waits for leaves to the others.
//!
//! A thread that goes through much under a lock takes it anew for each part of its work. A lock
//! alone does not see to it that those who came meanwhile are next: whoever lets go of it and takes
//! it again at once mostly has it again. Such a thread takes it with [`Aside::last`], which sleeps
//! until nobody of the others waits for the lock or has it. The one of them that lets go of it
//! last wakes the sleeper; no time is looked at.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};

pub(crate) struct Aside<T> {
    it: Mutex<T>,
    /// How many that came with [`Aside::first`] wait for the lock or have it.
    first: AtomicUsize,
    /// How many sleep until there is none of those.
    sleepers: AtomicUsize,
    /// How often there was none any more while somebody slept.
    through: Mutex<u64>,
    woken: Condvar,
}

/// What [`Aside::first`] gives. Its fields go in their order: whoever is woken finds the lock free.
pub(crate) struct First<'a, T> {
    it: MutexGuard<'a, T>,
    _counted: Counted<'a, T>,
}

struct Counted<'a, T>(&'a Aside<T>);

impl<T> Aside<T> {
    pub(crate) fn new(it: T) -> Self {
        Self {
            it: Mutex::new(it),
            first: AtomicUsize::new(0),
            sleepers: AtomicUsize::new(0),
            through: Mutex::new(0),
            woken: Condvar::new(),
        }
    }

    /// The lock, for a thread that somebody waits for.
    pub(crate) fn first(&self) -> First<'_, T> {
        self.first.fetch_add(1, Ordering::SeqCst);
        let counted = Counted(self);
        First {
            it: locked(&self.it),
            _counted: counted,
        }
    }

    /// The lock if nobody has it now, for a thread that does without what is behind it otherwise.
    pub(crate) fn free(&self) -> Option<MutexGuard<'_, T>> {
        self.it.try_lock().ok()
    }

    /// The lock, for a thread that nobody waits for. It lets everybody else go before it once: those
    /// that keep coming after that do not keep it from the lock for good.
    pub(crate) fn last(&self) -> MutexGuard<'_, T> {
        if self.first.load(Ordering::SeqCst) != 0 {
            let mut through = locked(&self.through);
            let before = *through;
            // Whoever lets go last either sees this one here, or was seen by it below as gone.
            self.sleepers.fetch_add(1, Ordering::SeqCst);
            while self.first.load(Ordering::SeqCst) != 0 && *through == before {
                through = (self.woken.wait(through)).unwrap_or_else(|held| held.into_inner());
            }
            self.sleepers.fetch_sub(1, Ordering::SeqCst);
        }
        locked(&self.it)
    }
}

impl<T> Drop for Counted<'_, T> {
    fn drop(&mut self) {
        let last = self.0.first.fetch_sub(1, Ordering::SeqCst) == 1;
        if last && self.0.sleepers.load(Ordering::SeqCst) != 0 {
            *locked(&self.0.through) += 1;
            self.0.woken.notify_all();
        }
    }
}

impl<T> Deref for First<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.it
    }
}

impl<T> DerefMut for First<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.it
    }
}

fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Waits until `is`, which another thread sees to.
    fn until(is: impl Fn() -> bool) {
        let began = Instant::now();
        while !is() {
            assert!(began.elapsed() < Duration::from_secs(20));
            std::thread::yield_now();
        }
    }

    #[test]
    fn nfr1_who_does_without_the_lock_has_it_only_when_it_is_free() {
        let lock = Aside::new(3);
        assert_eq!(lock.free().map(|it| *it), Some(3));
        let has = lock.first();
        assert!(lock.free().is_none());
        drop(has);
        assert_eq!(lock.free().map(|it| *it), Some(3));
    }

    #[test]
    fn nfr1_who_nobody_waits_for_sleeps_until_the_others_are_through_and_is_woken_by_the_last() {
        let lock = Arc::new(Aside::new(Vec::new()));
        let has = lock.first();
        let last = std::thread::spawn({
            let lock = lock.clone();
            move || lock.last().push("last")
        });
        until(|| lock.sleepers.load(Ordering::SeqCst) == 1);
        // This one came after the sleeper, and has the lock before it all the same.
        let first = std::thread::spawn({
            let lock = lock.clone();
            move || lock.first().push("first")
        });
        until(|| lock.first.load(Ordering::SeqCst) == 2);
        assert_eq!(*locked(&lock.through), 0);
        drop(has);
        first.join().unwrap();
        last.join().unwrap();
        assert_eq!(*lock.first(), ["first", "last"]);
        // Woken once, and with nobody asleep nobody is woken.
        assert_eq!(*locked(&lock.through), 1);
        assert_eq!(lock.sleepers.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn nfr1_who_stands_aside_has_its_turn_while_others_come_and_go() {
        const TIMES: usize = 20_000;
        let lock = Arc::new(Aside::new(0));
        let threads: Vec<_> = (0..4)
            .map(|which| {
                let lock = lock.clone();
                std::thread::spawn(move || {
                    for _ in 0..TIMES {
                        match which {
                            0 => *lock.last() += 1,
                            _ => *lock.first() += 1,
                        }
                    }
                })
            })
            .collect();
        until(|| threads.iter().all(|thread| thread.is_finished()));
        assert!(threads.into_iter().all(|thread| thread.join().is_ok()));
        assert_eq!(*lock.last(), 4 * TIMES);
        assert_eq!(lock.first.load(Ordering::SeqCst), 0);
    }
}
