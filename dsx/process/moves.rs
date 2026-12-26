//! Which of the kernel's pages are on their way between the kernel's memory and a guest process.
//!
//! A page goes to a process, comes back or is copied in several steps, and in some of them the
//! process has to answer. Nobody else may begin with that page meanwhile, and everybody may go on
//! with the others: a process that takes long to answer, or never does, holds up only those who
//! want one of the pages it was asked for.
//!
//! Whoever moves pages claims all of them at once ([`Moves::claim`]) and waits for no other page
//! while it has them, so no two wait for each other.

use std::sync::{Condvar, Mutex, MutexGuard};

/// The bytes from the first to before the second.
type Run = (u64, u64);

/// What one claim holds: pages, in runs from low to high that do not overlap, and the pages that
/// come into the memory of a space, by its number.
#[derive(Default)]
struct What {
    /// The few runs of nearly every claim, empty where unused.
    runs: [Run; 2],
    /// The runs of a claim of many.
    more: Vec<Run>,
    space: Option<u64>,
}

impl What {
    fn holds(&self, (from, to): Run) -> bool {
        let few = (self.runs.iter()).any(|&(first, end)| first < to && from < end);
        let next = self.more.partition_point(|&(_, end)| end <= from);
        few || from < to && self.more.get(next).is_some_and(|&(first, _)| first < to)
    }

    fn meets(&self, other: &What) -> bool {
        let (small, large) = match self.more.len() < other.more.len() {
            true => (self, other),
            false => (other, self),
        };
        self.space.is_some() && self.space == other.space
            || (small.runs.iter().chain(&small.more)).any(|&run| large.holds(run))
    }
}

#[derive(Default)]
struct Claims {
    made: u64,
    held: Vec<(u64, What)>,
    /// How many wait for a claim to end.
    waiting: usize,
}

/// The pages that are on their way now.
#[derive(Default)]
pub(crate) struct Moves {
    claims: Mutex<Claims>,
    ended: Condvar,
    /// Somebody waits for a claim to end now, or has what it waited for.
    #[cfg(test)]
    news: Condvar,
}

/// Pages nobody else moves for as long as this lives.
pub(crate) struct Claim<'a> {
    moves: &'a Moves,
    number: u64,
}

impl Moves {
    fn claims(&self) -> MutexGuard<'_, Claims> {
        self.claims.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn take(&self, what: What) -> Claim<'_> {
        let mut claims = self.claims();
        while claims.held.iter().any(|(_, held)| held.meets(&what)) {
            claims.waiting += 1;
            #[cfg(test)]
            self.news.notify_all();
            claims = self
                .ended
                .wait(claims)
                .unwrap_or_else(|held| held.into_inner());
            claims.waiting -= 1;
        }
        claims.made += 1;
        let number = claims.made;
        claims.held.push((number, what));
        Claim {
            moves: self,
            number,
        }
    }

    /// Whether no page is claimed now.
    #[cfg(test)]
    pub(crate) fn none(&self) -> bool {
        self.claims().held.is_empty()
    }

    /// Says that `done` is so, to [`Moves::waits_unless`].
    #[cfg(test)]
    pub(crate) fn says(&self, done: &std::sync::atomic::AtomicBool) {
        let _claims = self.claims();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        self.news.notify_all();
    }

    /// Whether somebody waits for a claim to end, once that or `done` is so.
    #[cfg(test)]
    pub(crate) fn waits_unless(&self, done: &std::sync::atomic::AtomicBool) -> bool {
        let done = || done.load(std::sync::atomic::Ordering::Relaxed);
        let unknown = |claims: &mut Claims| !done() && claims.waiting == 0;
        drop(
            (self.news.wait_while(self.claims(), unknown)).unwrap_or_else(|held| held.into_inner()),
        );
        !done()
    }

    /// Claims the `len` bytes from `at`, once nobody else has any of them.
    pub(crate) fn claim(&self, at: u64, len: u64) -> Claim<'_> {
        self.take(What {
            runs: [(at, at + len), (0, 0)],
            ..What::default()
        })
    }

    /// Claims the `len` bytes from `to`, which come into the memory of `space`, and as many from
    /// `from`, which they are of.
    pub(crate) fn claim_into(&self, space: u64, to: u64, from: u64, len: u64) -> Claim<'_> {
        self.take(What {
            runs: [(to, to + len), (from, from + len)],
            space: Some(space),
            ..What::default()
        })
    }

    /// Has no page come into the memory of `space` by [`Moves::claim_into`] while the claim lives.
    /// Its holder may claim pages too: whoever has those waits for no claim.
    pub(crate) fn claim_space(&self, space: u64) -> Claim<'_> {
        self.take(What {
            space: Some(space),
            ..What::default()
        })
    }

    /// Claims the pages, or pieces, of `len` bytes at each of `pages`.
    pub(crate) fn claim_all(&self, pages: impl IntoIterator<Item = u64>, len: u64) -> Claim<'_> {
        let mut pages: Vec<u64> = pages.into_iter().collect();
        pages.sort_unstable();
        pages.dedup();
        let mut more: Vec<Run> = Vec::new();
        for at in pages {
            match more.last_mut() {
                Some((_, end)) if *end == at => *end += len,
                _ => more.push((at, at + len)),
            }
        }
        self.take(What {
            more,
            ..What::default()
        })
    }
}

impl Claim<'_> {
    /// Whether the byte at `at` is claimed by this.
    pub(crate) fn has(&self, at: u64) -> bool {
        (self.moves.claims().held.iter())
            .any(|(number, what)| *number == self.number && what.holds((at, at + 1)))
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut claims = self.moves.claims();
        claims.held.retain(|(number, _)| *number != self.number);
        let waits = claims.waiting > 0;
        drop(claims);
        if waits {
            self.moves.ended.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    const PAGE: u64 = 4096;

    /// Whether `other` gets its claim while `first` is held, and that it does once that is let go.
    /// Which of the two it is `other` says itself, by having its claim or by waiting for one to
    /// end, so it does not matter how long its thread takes to run.
    fn goes_on(moves: &Moves, first: Claim<'_>, other: impl Fn(&Moves) + Send) -> bool {
        let done = &AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                other(moves);
                let _claims = moves.claims();
                done.store(true, Ordering::Relaxed);
                moves.news.notify_all();
            });
            let unknown = |claims: &mut Claims| {
                let done = done.load(Ordering::Relaxed);
                !done && claims.waiting == 0
            };
            drop(moves.news.wait_while(moves.claims(), unknown).unwrap());
            let went = done.load(Ordering::Relaxed);
            drop(first);
            // Only a wake that never comes takes this long. The thread is woken then, as the test
            // could not end with it asleep.
            let (claims, late) = (moves.news)
                .wait_timeout_while(moves.claims(), Duration::from_secs(60), |_| {
                    !done.load(Ordering::Relaxed)
                })
                .unwrap();
            let waiting = claims.waiting;
            drop(claims);
            moves.ended.notify_all();
            assert!(
                !late.timed_out(),
                "the claim it met ended, and it did not go on: {waiting} thread(s) wait"
            );
            went
        })
    }

    #[test]
    fn nfr5_a_page_on_its_way_holds_up_only_those_who_want_it() {
        let moves = Moves::default();
        let first = || moves.claim(4 * PAGE, 2 * PAGE);
        assert!(goes_on(&moves, first(), |it| drop(
            it.claim(6 * PAGE, PAGE)
        )));
        assert!(goes_on(&moves, first(), |it| drop(
            it.claim(3 * PAGE, PAGE)
        )));
        assert!(!goes_on(&moves, first(), |it| drop(
            it.claim(5 * PAGE, PAGE)
        )));
        let into = |it: &Moves| drop(it.claim_into(7, 9 * PAGE, 4 * PAGE, PAGE));
        assert!(!goes_on(&moves, first(), into), "the page it copies");
        assert!(goes_on(&moves, moves.claim(PAGE, PAGE), into));
        assert!(!goes_on(&moves, moves.claim_space(7), into), "its space");
        assert!(goes_on(&moves, moves.claim_space(8), into));
    }

    #[test]
    fn nfr5_many_pages_are_claimed_as_the_runs_they_are() {
        let moves = Moves::default();
        let many = || moves.claim_all([9, 2, 3, 6, 3].map(|page| page * PAGE), PAGE);
        let claim = many();
        let held: Vec<u64> = (0..12).filter(|page| claim.has(page * PAGE)).collect();
        assert_eq!(held, [2, 3, 6, 9]);
        drop(claim);
        assert!(goes_on(&moves, many(), |it| drop(
            it.claim(4 * PAGE, 2 * PAGE)
        )));
        assert!(!goes_on(&moves, many(), |it| drop(
            it.claim(4 * PAGE, 3 * PAGE)
        )));
        assert!(goes_on(&moves, many(), |it| {
            drop(it.claim_all([4 * PAGE, 7 * PAGE, 10 * PAGE], PAGE))
        }));
        assert!(!goes_on(&moves, many(), |it| {
            drop(it.claim_all([4 * PAGE, 9 * PAGE, 10 * PAGE], PAGE))
        }));
        assert!(goes_on(&moves, moves.claim_all([], PAGE), |it| {
            drop(it.claim_all([], PAGE))
        }));
    }
}
