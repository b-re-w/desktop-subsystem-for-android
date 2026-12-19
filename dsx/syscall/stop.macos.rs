//! A line of stops on macOS: a shared memory object that both processes map, with a word at
//! its end that wakes the process's side.

use super::Marks;
use crate::shared::{self, Mapping};
use std::io::Result;
use std::sync::atomic::AtomicU32;

const LEN: usize = 4096;
/// Where the wake-up is, behind the marks.
const ASKED: usize = LEN - 4;
const _: () = assert!(std::mem::size_of::<Marks>() <= ASKED);

pub(crate) struct Shared {
    memory: Mapping,
}

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        Ok(Self {
            memory: Mapping::create(LEN)?,
        })
    }

    /// # Safety
    ///
    /// The first handle is this process's own descriptor of a line's memory, in the order
    /// [`Shared::handles`] gives. The result owns it.
    pub(crate) unsafe fn open(handles: [usize; 2]) -> Result<Self> {
        Ok(Self {
            // SAFETY: by the caller's contract.
            memory: unsafe { Mapping::open(handles[0] as i32, LEN)? },
        })
    }

    pub(crate) fn handles(&self) -> [usize; 2] {
        [self.memory.fd() as usize, 0]
    }

    pub(crate) fn marks(&self) -> &Marks {
        // SAFETY: every field of `Marks` is an atomic, and it fits at the start of the mapping.
        unsafe { self.memory.at(0) }
    }

    fn word(&self) -> &AtomicU32 {
        // SAFETY: an atomic word, aligned, behind the marks.
        unsafe { self.memory.at(ASKED) }
    }

    pub(crate) fn wake(&self) {
        shared::wake(self.word());
    }

    pub(crate) fn sleep(&self) {
        shared::sleep(self.word(), None);
    }
}
