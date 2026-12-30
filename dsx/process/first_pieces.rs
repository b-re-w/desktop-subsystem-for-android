//! The pieces of the kernel's memory that a new process is given before its first thread runs.
//!
//! The kernel's code in a new process's compartment reaches for much the same memory in each: its own data
//! and what it does a program's first calls and its end with. The process has none of it, and each piece is
//! asked for as it is touched, which takes two threads woken, one after the other. Meanwhile the process's
//! partition is being made for longer than all of that takes. So the pieces that two processes reached for
//! as they began are given to those after them with their queue, and the process takes them up while it
//! waits for its partition.
//!
//! It is only what they reached for that is given, and no memory is made for it: a view in the new process,
//! as it would have had a moment later. What the kernel frees is no such piece any more.

use std::collections::BTreeMap;

/// How many pieces of one process count as those it began with, and the most that one is given.
pub(crate) const MOST: usize = 128;

/// How many pieces are remembered at the most. When that is reached, those that one process alone reached
/// for go: a process has some that are nobody else's, such as its first thread's stack.
const REMEMBERED: usize = 4 * MOST;

struct Reached {
    /// The number of the piece ([`dsx_memory::Pool::piece`]): with another one the memory is something else.
    made: u64,
    /// The last process that reached for it, by its space, and whether another had before.
    by: u64,
    shared: bool,
}

#[derive(Default)]
pub(crate) struct FirstPieces(BTreeMap<u64, Reached>);

impl FirstPieces {
    /// The kernel's code of the process of `space`, which began just now, reached for the piece numbered
    /// `made` at `at`.
    pub(crate) fn reached(&mut self, space: u64, at: u64, made: u64) {
        if self.0.len() >= REMEMBERED && !self.0.contains_key(&at) {
            self.0.retain(|_, it| it.shared);
            if self.0.len() >= REMEMBERED {
                return;
            }
        }
        let new = Reached {
            made,
            by: space,
            shared: false,
        };
        let known = self.0.entry(at).or_insert(new);
        if known.made != made {
            *known = Reached {
                made,
                by: space,
                shared: false,
            };
        }
        known.shared |= known.by != space;
        known.by = space;
    }

    /// The piece at `at` is the kernel's no more.
    pub(crate) fn gone(&mut self, at: u64) {
        self.0.remove(&at);
    }

    /// What the next process is given: where each piece is, and its number.
    pub(crate) fn next(&self) -> Vec<(u64, u64)> {
        (self.0.iter())
            .filter(|(_, it)| it.shared)
            .map(|(&at, it)| (at, it.made))
            .take(MOST)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr33_what_two_processes_began_with_is_given_to_the_next() {
        let mut pieces = FirstPieces::default();
        pieces.reached(1, 10, 5);
        pieces.reached(1, 10, 5);
        pieces.reached(1, 20, 6);
        assert_eq!(pieces.next(), [], "one process alone had them");
        pieces.reached(2, 10, 5);
        assert_eq!(pieces.next(), [(10, 5)]);
        // The memory there is another one now, which nobody else reached for.
        pieces.reached(3, 10, 7);
        assert_eq!(pieces.next(), []);
        pieces.reached(4, 10, 7);
        assert_eq!(pieces.next(), [(10, 7)]);
        pieces.gone(10);
        assert_eq!(pieces.next(), []);
    }

    #[test]
    fn x_fr33_what_is_remembered_of_new_processes_has_an_end() {
        let mut pieces = FirstPieces::default();
        for space in [1, 2] {
            pieces.reached(space, 1, 1);
        }
        for own in 0..10 * REMEMBERED as u64 {
            pieces.reached(own, 100 + own, 1);
            assert!(pieces.0.len() <= REMEMBERED);
        }
        assert_eq!(pieces.next(), [(1, 1)]);
        for at in 0..10 * REMEMBERED as u64 {
            pieces.reached(1, at, 1);
            pieces.reached(2, at, 1);
        }
        assert!(pieces.0.len() <= REMEMBERED);
        assert_eq!(pieces.next().len(), MOST);
    }
}
