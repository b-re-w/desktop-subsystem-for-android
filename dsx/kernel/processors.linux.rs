//! The processors of a Linux host: one set, and a thread may run on any of them, so nothing is
//! placed. The count is of the processors online, not of those the calling thread may use or a
//! control group's share of time, which the host's scheduler applies to the threads as they run.

use super::{Mask, Place};

pub(super) fn count() -> usize {
    // SAFETY: the call takes a value only.
    let online = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    usize::try_from(online).unwrap_or(1)
}

pub(super) fn groups() -> Vec<Mask> {
    Vec::new()
}

pub(super) struct Before;

pub(super) fn place(_: Place) -> Option<Before> {
    None
}
