//! Which pieces of the kernel's memory one process was given, as the kernel's side keeps it.
//!
//! The process says which pieces it has no page of any more, and only the kernel's side knows
//! whether a change it queued since reaches one of them: a piece is taken back when neither has a
//! use for it.

use std::collections::BTreeMap;

/// A piece that the process was given.
struct Given {
    /// Its number in the kernel's process ([`dsx_memory::Pool::piece`]).
    made: u64,
    /// The number of the last change in the process's queue that reaches the piece.
    named: u64,
    /// How often the piece is held for the process ([`Pieces::hold`]).
    held: u32,
    /// The kernel's code in the process's compartment uses the piece ([`Pieces::keep`]).
    kept: bool,
    /// The process said that it is done with the piece, after the change numbered `named`.
    idle: bool,
}

impl Given {
    fn new(made: u64) -> Self {
        Self {
            made,
            named: 0,
            held: 0,
            kept: false,
            idle: false,
        }
    }
}

/// The pieces a process has, by where each is.
#[derive(Default)]
pub(crate) struct Pieces(BTreeMap<u64, Given>);

impl Pieces {
    /// The process has the piece numbered `made` at `at` from now on, and no other there.
    pub(crate) fn give(&mut self, at: u64, made: u64) {
        self.0.insert(at, Given::new(made));
    }

    /// The number of the piece the process has at `at`.
    pub(crate) fn made(&self, at: u64) -> Option<u64> {
        self.0.get(&at).map(|given| given.made)
    }

    /// Where each piece is.
    pub(crate) fn all(&self) -> Vec<u64> {
        self.0.keys().copied().collect()
    }

    /// Forgets the piece at `at`, whatever it is.
    pub(crate) fn forget(&mut self, at: u64) {
        self.0.remove(&at);
    }

    /// Forgets the piece at `at` if it is the one numbered `made`, and says whether it was.
    pub(crate) fn gone(&mut self, at: u64, made: u64) -> bool {
        let was = self.made(at) == Some(made);
        if was {
            self.forget(at);
        }
        was
    }

    /// Keeps that the change numbered `number` of the process's queue reaches the piece at `at`.
    pub(crate) fn name(&mut self, at: u64, number: u64) {
        if let Some(given) = self.0.get_mut(&at) {
            given.named = number;
            given.idle = false;
        }
    }

    /// Keeps the piece at `at` with the process, whatever the process says of it, until
    /// [`Pieces::release`] was called as often.
    pub(crate) fn hold(&mut self, at: u64) {
        if let Some(given) = self.0.get_mut(&at) {
            given.held += 1;
        }
    }

    /// Keeps the piece at `at` with the process until it is another one or gone, whatever the process
    /// says of it and whatever program it goes on with: the kernel's code runs in its compartment with
    /// every one of them, and uses the same memory.
    pub(crate) fn keep(&mut self, at: u64) {
        if let Some(given) = self.0.get_mut(&at) {
            given.kept = true;
        }
    }

    /// Undoes one [`Pieces::hold`]. Forgets the piece when the process said meanwhile that it is
    /// done with it, and says whether it did.
    pub(crate) fn release(&mut self, at: u64) -> bool {
        let Some(given) = self.0.get_mut(&at) else {
            return false;
        };
        given.held = given.held.saturating_sub(1);
        let done = given.held == 0 && !given.kept && given.idle;
        if done {
            self.forget(at);
        }
        done
    }

    /// The process says that it had no page of the piece at `at` when it had applied `applied`
    /// changes. Forgets the piece, unless a later change names it or it is held, and says whether
    /// it did.
    pub(crate) fn idle(&mut self, at: u64, applied: u64) -> bool {
        let Some(given) = self.0.get_mut(&at) else {
            return false;
        };
        if given.named > applied {
            return false;
        }
        given.idle = true;
        let done = given.held == 0 && !given.kept;
        if done {
            self.forget(at);
        }
        done
    }

    /// The process reads another queue from now on, whose changes are counted from the first. It
    /// says anew which pieces it has no page of, and never the one it reads the queue in.
    pub(crate) fn renew(&mut self) {
        for given in self.0.values_mut() {
            *given = Given {
                kept: given.kept,
                ..Given::new(given.made)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr1_a_piece_is_taken_back_only_when_no_later_change_reaches_it() {
        let mut pieces = Pieces::default();
        pieces.give(0, 7);
        pieces.name(0, 5);
        assert!(!pieces.idle(0, 4), "change 5 maps a page of it");
        assert_eq!(pieces.made(0), Some(7));
        assert!(pieces.idle(0, 5));
        assert_eq!(pieces.made(0), None);
        assert!(!pieces.idle(0, 5), "the process has none there");
    }

    #[test]
    fn nfr1_a_held_piece_is_taken_back_once_nobody_holds_it() {
        let mut pieces = Pieces::default();
        pieces.give(0, 7);
        pieces.hold(0);
        pieces.hold(0);
        assert!(!pieces.idle(0, 9));
        assert!(!pieces.release(0));
        assert!(pieces.release(0), "the process was done with it before");

        pieces.give(0, 8);
        pieces.hold(0);
        assert!(!pieces.idle(0, 9));
        pieces.name(0, 10);
        assert!(!pieces.release(0), "a change since maps a page of it");
        assert!(pieces.idle(0, 10));
    }

    #[test]
    fn nfr1_another_queue_counts_its_changes_from_the_first() {
        let mut pieces = Pieces::default();
        pieces.give(0, 7);
        pieces.name(0, 500);
        pieces.renew();
        assert!(pieces.idle(0, 0));
    }

    #[test]
    fn x_fr33_a_piece_the_kernels_code_uses_stays_with_the_next_program_until_it_is_gone() {
        let mut pieces = Pieces::default();
        for at in [0, 1] {
            pieces.give(at, 7);
            pieces.hold(at);
        }
        pieces.keep(0);
        pieces.renew();
        assert!(!pieces.idle(0, 0));
        assert!(pieces.idle(1, 0), "it was for the last program alone");
        pieces.hold(0);
        assert!(!pieces.release(0));
        assert_eq!(pieces.made(0), Some(7));
        assert!(pieces.gone(0, 7), "the kernel freed it");
        // What comes there next is not the one that was used.
        pieces.give(0, 8);
        assert!(pieces.idle(0, 0));
    }
}
