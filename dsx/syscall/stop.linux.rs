//! A line of stops on Linux: a memory file both processes map, and one eventfd that wakes the
//! process's side.

use super::Marks;
use crate::shared;
use std::io::Result;

const _: () = assert!(std::mem::size_of::<Marks>() <= shared::LEN);

pub(crate) struct Shared(shared::Mapped<1>);

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        shared::Mapped::create(c"dsx-stops").map(Self)
    }

    /// # Safety
    ///
    /// The handles are this process's own descriptors of a line, in the order
    /// [`Shared::handles`] gives. The result owns them.
    pub(crate) unsafe fn open(handles: [usize; 2]) -> Result<Self> {
        // SAFETY: the caller's contract.
        unsafe { shared::Mapped::open(&handles).map(Self) }
    }

    pub(crate) fn handles(&self) -> [usize; 2] {
        let handles = self.0.handles();
        [handles[0], handles[1]]
    }

    pub(crate) fn marks(&self) -> &Marks {
        // SAFETY: the view is mapped and `LEN` bytes long for as long as `self` lives, and every
        // field of `Marks` is an atomic, valid for any bytes.
        unsafe { &*self.0.view().cast::<Marks>() }
    }

    pub(crate) fn wake(&self) {
        self.0.wake(0);
    }

    pub(crate) fn sleep(&self) {
        self.0.sleep(0, None);
    }
}
