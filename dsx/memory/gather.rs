//! Pieces of a pool, side by side in one more view of this process.
//!
//! A kernel hands a device's memory out as pieces of its pool that need not lie together: what it
//! has free in pieces of [`crate::VIEW`] bytes. The process that made the pool reaches each piece
//! where the pool's view has it already, but a device of the host writes a picture or a stream of
//! sound as one run of bytes. So the pieces are shown once more, in their order, at addresses that
//! follow each other. Nothing is copied and nothing more is committed: these are the same pages,
//! which the kernel and the guest process that maps them see too.
//!
//! The pieces stay the kernel's. It does not hand them out again before this view is gone, which
//! it hears of from whoever keeps the view.

use crate::{Pool, VIEW};
use std::io::{Error, ErrorKind, Result};

#[path = "gather.mingw.rs"]
mod host;

/// The pieces of a pool that one view shows side by side.
pub struct Gathered {
    host: host::View,
    len: usize,
}

impl Gathered {
    /// Shows the pieces of `pool` that begin at `pieces`, each a place in the pool that is a
    /// multiple of [`VIEW`], one after the other from the view's start.
    pub fn new(pool: &Pool, pieces: &[u64]) -> Result<Self> {
        if pieces.is_empty() {
            return Err(Error::new(ErrorKind::InvalidInput, "no pieces to show"));
        }
        for &piece in pieces {
            let inside = piece.checked_add(VIEW).is_some_and(|end| end <= pool.len());
            if piece % VIEW != 0 || !inside {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "a piece is not a whole piece of the pool",
                ));
            }
        }
        // Each piece of the pool is a section of its own, which this process has while the
        // kernel uses the piece. A view keeps its section's pages even after the pool closes it.
        let sections = pieces
            .iter()
            .map(|&piece| {
                pool.piece(piece)
                    .map(|(section, _)| section)
                    .ok_or_else(|| {
                        Error::new(ErrorKind::NotFound, "a piece of the pool has no memory yet")
                    })
            })
            .collect::<Result<Vec<usize>>>()?;
        Ok(Self {
            host: host::View::new(&sections)?,
            len: pieces.len() * VIEW as usize,
        })
    }

    /// The first byte of the view in this process. The bytes stay there for as long as this
    /// lives.
    pub fn as_ptr(&self) -> *mut u8 {
        self.host.base()
    }

    /// How many bytes the view shows: [`VIEW`] for each piece.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the view shows nothing. It never does.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
