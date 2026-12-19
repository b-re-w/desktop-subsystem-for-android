//! A channel's shared memory and its two wake-ups on Linux: a memory file both processes map,
//! and one eventfd for each side that can sleep.

use super::{Side, Slot};
use crate::shared;
use std::io::Result;
use std::time::Duration;

const _: () = assert!(std::mem::size_of::<Slot>() <= shared::LEN);

pub(crate) struct Shared(shared::Mapped<2>);

fn event(side: Side) -> usize {
    match side {
        Side::Kernel => 0,
        Side::Caller => 1,
    }
}

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        shared::Mapped::create(c"dsx-channel").map(Self)
    }

    /// # Safety
    ///
    /// The handles are this process's own descriptors of a channel, in the order
    /// [`Shared::handles`] gives. The result owns them.
    pub(crate) unsafe fn open(handles: [usize; 3]) -> Result<Self> {
        // SAFETY: the caller's contract.
        unsafe { shared::Mapped::open(&handles).map(Self) }
    }

    pub(crate) fn handles(&self) -> [usize; 3] {
        let handles = self.0.handles();
        [handles[0], handles[1], handles[2]]
    }

    pub(crate) fn slot(&self) -> &Slot {
        // SAFETY: the view is mapped and `LEN` bytes long for as long as `self` lives, and every
        // field of `Slot` is an atomic, valid for any bytes.
        unsafe { &*self.0.view().cast::<Slot>() }
    }

    pub(crate) fn wake(&self, side: Side) {
        self.0.wake(event(side));
    }

    /// Sleeps until `side` is woken, or for `most` if that is shorter. Returns whether it was
    /// woken.
    pub(crate) fn sleep(&self, side: Side, most: Option<Duration>) -> bool {
        self.0.sleep(event(side), most)
    }
}
