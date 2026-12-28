//! Which pieces of a disk a file is in, for who makes the lists of a disk that comes in pieces: what a guest needs is
//! said by its files, and a disk comes a [`PIECE`] at a time.

use std::collections::BTreeSet;
use std::ops::Range;

use crate::pieces::PIECE;

/// A file of a guest's system, and where its data is on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub path: String,
    pub start: u64,
    pub size: u64,
}

impl Placed {
    /// The pieces that have some of it.
    pub fn pieces(&self) -> Range<u64> {
        self.start / PIECE..(self.start + self.size).div_ceil(PIECE)
    }

    /// Whether some of it is in one of `pieces`. A small file is in a piece with others, and any of them may be what
    /// was read of it.
    pub fn is_in(&self, pieces: &BTreeSet<u64>) -> bool {
        self.size > 0 && pieces.range(self.pieces()).next().is_some()
    }
}

/// The pieces that have some of `files`.
pub fn pieces_of<'a>(files: impl IntoIterator<Item = &'a Placed>) -> BTreeSet<u64> {
    files.into_iter().flat_map(Placed::pieces).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_nfr11_a_file_is_in_each_piece_that_has_some_of_it() {
        let one = |start, size| Placed {
            path: String::new(),
            start,
            size,
        };
        assert_eq!(one(PIECE - 1, 2).pieces(), 0..2);
        assert_eq!(one(PIECE, PIECE).pieces(), 1..2);
        assert!(one(PIECE, 0).pieces().is_empty());
        let read = BTreeSet::from([3]);
        assert!(one(3 * PIECE + 5, 1).is_in(&read) && one(PIECE, 3 * PIECE).is_in(&read));
        assert!(!one(2 * PIECE, PIECE).is_in(&read) && !one(3 * PIECE, 0).is_in(&read));
        let all = [one(0, 1), one(5, 1), one(2 * PIECE, PIECE + 1)];
        assert_eq!(pieces_of(&all), BTreeSet::from([0, 2, 3]));
    }
}
