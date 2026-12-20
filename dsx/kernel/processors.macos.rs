//! The processors of a macOS host: one set, and a thread may run on any of them, so nothing is
//! placed. The standard library counts the processors online, as the system says.

use super::{Mask, Place};

pub(super) fn count() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get())
}

pub(super) fn groups() -> Vec<Mask> {
    Vec::new()
}

pub(super) struct Before;

pub(super) fn place(_: Place) -> Option<Before> {
    None
}
