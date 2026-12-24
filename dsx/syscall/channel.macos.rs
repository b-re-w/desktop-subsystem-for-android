//! A channel's shared memory and its two wake-ups on macOS: a shared memory object that both
//! processes map, with a word at its end for each side that can sleep.

use super::{Side, Slot};
use crate::shared::{self, Mapping};
use std::io::Result;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

const LEN: usize = 4096;
/// Where the two sides' wake-ups are, behind the slot.
const KERNEL: usize = LEN - 8;
const CALLER: usize = LEN - 4;
const _: () = assert!(std::mem::size_of::<Slot>() <= KERNEL);

/// What the host counted as the calling thread's time, which only a thread that is let go is asked
/// for ([`super::Channel::let_go`]). None is on this host: a processor of the kernel's stays with
/// each while its code runs, and the kernel counts that processor's time itself.
pub(crate) fn used() -> u64 {
    unreachable!("no thread is let go on this host")
}

/// As [`used`].
pub(crate) fn parts() -> [u64; 2] {
    unreachable!("no thread is let go on this host")
}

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
    /// The first handle is this process's own descriptor of a channel's memory, in the order
    /// [`Shared::handles`] gives. The result owns it.
    pub(crate) unsafe fn open(handles: [usize; 3]) -> Result<Self> {
        Ok(Self {
            // SAFETY: by the caller's contract.
            memory: unsafe { Mapping::open(handles[0] as i32, LEN)? },
        })
    }

    pub(crate) fn handles(&self) -> [usize; 3] {
        [self.memory.fd() as usize, 0, 0]
    }

    pub(crate) fn slot(&self) -> &Slot {
        // SAFETY: every field of `Slot` is an atomic, and it fits at the start of the mapping.
        unsafe { self.memory.at(0) }
    }

    fn word(&self, side: Side) -> &AtomicU32 {
        let at = match side {
            Side::Kernel => KERNEL,
            Side::Caller => CALLER,
        };
        // SAFETY: an atomic word, aligned, behind the slot.
        unsafe { self.memory.at(at) }
    }

    pub(crate) fn wake(&self, side: Side) {
        shared::wake(self.word(side));
    }

    /// A thread whose code runs in a compartment is never let go: the kernel's side always
    /// waits on its word, so there is no bell.
    pub(crate) fn ring(&self) {}

    pub(crate) fn rings(&self, _bell: usize) {}

    /// Sleeps until `side` is woken, or for `most` if that is shorter. Returns whether it was
    /// woken.
    pub(crate) fn sleep(&self, side: Side, most: Option<Duration>) -> bool {
        shared::sleep(self.word(side), most)
    }
}
