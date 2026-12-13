//! The way a system call takes from a guest process to the guest's kernel and back.
//!
//! The kernel is another host process, so a call crosses a process boundary twice. A channel
//! is one call's worth of memory that both processes map, and one channel serves one guest
//! thread: the thread that left the compartment writes the call into it, the kernel's thread
//! for that guest thread reads it and writes the answer.
//!
//! Each side first waits for the other by reading the shared memory for a short, bounded time,
//! and only then sleeps until the other side wakes it. While calls follow each other closely,
//! neither side sleeps, and a call costs no trip through the host's scheduler. When they stop,
//! both sides are asleep and nothing runs.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(windows)]
#[path = "channel.mingw.rs"]
mod host;

/// How many arguments a system call carries.
pub const ARGUMENTS: usize = 6;

/// One system call: its number and its arguments, as the guest's code left them in registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Call {
    pub number: u64,
    pub arguments: [u64; ARGUMENTS],
}

const IDLE: u32 = 0;
const CALLED: u32 = 1;
const TAKEN: u32 = 2;
const ANSWERED: u32 = 3;
const CLOSED: u32 = 4;

/// What both processes map. A fresh mapping is all zeroes, which is an idle channel.
#[repr(C, align(64))]
pub(crate) struct Slot {
    state: AtomicU32,
    kernel_asleep: AtomicU32,
    caller_asleep: AtomicU32,
    number: AtomicU64,
    arguments: [AtomicU64; ARGUMENTS],
    result: AtomicU64,
}

/// Which of the two sleepers a wake is for.
#[derive(Clone, Copy)]
pub(crate) enum Side {
    Kernel,
    Caller,
}

/// One end of a channel. The same type serves both ends: the guest thread's side uses
/// [`Channel::call`], the kernel's side [`Channel::next`] and [`Channel::answer`].
pub struct Channel {
    shared: host::Shared,
    spin: Duration,
}

impl Channel {
    /// How long a side reads the shared memory before it sleeps, unless told otherwise. It is
    /// a few times what the other side needs to answer a call that does not block.
    pub const SPIN: Duration = Duration::from_micros(20);

    /// Makes a channel. `spin` is how long this end waits awake before it sleeps.
    pub fn create(spin: Duration) -> std::io::Result<Self> {
        Ok(Self {
            shared: host::Shared::create()?,
            spin,
        })
    }

    /// What another process needs to open this channel's other end: values of handles that a
    /// process started by this one inherits.
    pub fn handles(&self) -> [usize; 3] {
        self.shared.handles()
    }

    /// Opens a channel from the handles its maker gave.
    ///
    /// # Safety
    ///
    /// `handles` are this process's own handles of a channel, from [`Channel::handles`] of the
    /// process that made it, and nothing else uses or closes them.
    pub unsafe fn open(handles: [usize; 3], spin: Duration) -> std::io::Result<Self> {
        Ok(Self {
            // SAFETY: the caller's contract.
            shared: unsafe { host::Shared::open(handles)? },
            spin,
        })
    }

    fn slot(&self) -> &Slot {
        self.shared.slot()
    }

    /// Sends a call to the kernel's side and waits for its answer. `None` when the channel is
    /// closed, before or during the call.
    pub fn call(&self, call: Call) -> Option<u64> {
        let slot = self.slot();
        slot.number.store(call.number, Ordering::Relaxed);
        for (to, from) in slot.arguments.iter().zip(call.arguments) {
            to.store(from, Ordering::Relaxed);
        }
        slot.state
            .compare_exchange(IDLE, CALLED, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        self.wake(Side::Kernel);
        if self.wait(Side::Caller, |state| state == ANSWERED || state == CLOSED) == CLOSED {
            return None;
        }
        let result = slot.result.load(Ordering::Relaxed);
        slot.state
            .compare_exchange(ANSWERED, IDLE, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        Some(result)
    }

    /// Waits for the next call. `None` when the channel is closed.
    pub fn next(&self) -> Option<Call> {
        let slot = self.slot();
        if self.wait(Side::Kernel, |state| state == CALLED || state == CLOSED) == CLOSED {
            return None;
        }
        // A call is taken once: until it is answered, the next wait is for the call after it.
        slot.state
            .compare_exchange(CALLED, TAKEN, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        Some(Call {
            number: slot.number.load(Ordering::Relaxed),
            arguments: std::array::from_fn(|i| slot.arguments[i].load(Ordering::Relaxed)),
        })
    }

    /// Answers the call [`Channel::next`] returned.
    pub fn answer(&self, result: u64) {
        let slot = self.slot();
        slot.result.store(result, Ordering::Relaxed);
        if slot
            .state
            .compare_exchange(TAKEN, ANSWERED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.wake(Side::Caller);
        }
    }

    /// Closes the channel for both ends: a side that waits returns, and no call is taken any
    /// more. Either end may close it, and so may whoever sees the other process end.
    pub fn close(&self) {
        let slot = self.slot();
        slot.state.store(CLOSED, Ordering::SeqCst);
        slot.kernel_asleep.store(0, Ordering::SeqCst);
        slot.caller_asleep.store(0, Ordering::SeqCst);
        self.shared.wake(Side::Kernel);
        self.shared.wake(Side::Caller);
    }

    fn asleep(&self, side: Side) -> &AtomicU32 {
        match side {
            Side::Kernel => &self.slot().kernel_asleep,
            Side::Caller => &self.slot().caller_asleep,
        }
    }

    /// Wakes `side` if it sleeps. It costs a call into the host only then.
    fn wake(&self, side: Side) {
        if self.asleep(side).swap(0, Ordering::SeqCst) == 1 {
            self.shared.wake(side);
        }
    }

    /// Waits as `side` until the state is one `ready` accepts, and returns it.
    fn wait(&self, side: Side, ready: impl Fn(u32) -> bool) -> u32 {
        let state = &self.slot().state;
        let now = state.load(Ordering::SeqCst);
        if ready(now) {
            return now;
        }
        if !self.spin.is_zero() {
            let start = Instant::now();
            loop {
                for _ in 0..32 {
                    let now = state.load(Ordering::SeqCst);
                    if ready(now) {
                        return now;
                    }
                    std::hint::spin_loop();
                }
                if start.elapsed() >= self.spin {
                    break;
                }
            }
        }
        let asleep = self.asleep(side);
        loop {
            // The other side stores the state and then reads this flag; this side stores the
            // flag and then reads the state. One of the two always sees the other.
            asleep.store(1, Ordering::SeqCst);
            let now = state.load(Ordering::SeqCst);
            if ready(now) {
                asleep.store(0, Ordering::SeqCst);
                return now;
            }
            self.shared.sleep(side);
        }
    }
}
