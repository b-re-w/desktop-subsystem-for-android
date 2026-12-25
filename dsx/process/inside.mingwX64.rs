//! The kernel's own code in a guest process's compartment, on an x86-64 processor: which
//! compartment has a place for it, how a thread enters it, and what this process does when it
//! leaves in the middle of its work.
//!
//! The kernel's memory is the pool, of which this process has the pieces it was given. A thread that
//! reaches for another asks for it ([`Next::Piece`]). For everything else its registers go into
//! the kernel's memory, and the kernel's process goes on with them ([`Next::Outside`]).

use super::{Failure, Process};
use dsx_memory::{Pool, VIEW};
use dsx_syscall::channel::LEFT_WORDS;
use dsx_syscall::door::{Door, OUTSIDE};
use dsx_syscall::inside::Kernel;
use dsx_syscall::{Compartment, Exit, SyscallTrap, Thread};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The words of the kernel's registers are this many bytes behind the one that says where the
/// thread is.
const WORDS_AT: u64 = 8;

/// The process's compartment, with a place for the kernel's memory where `kernel` says that it is
/// ([`crate::Start::kernel`]) and the processor has the addresses.
pub(super) fn compartment(kernel: &[u64; 6]) -> Result<Compartment, Failure> {
    let [base, len, code, code_end, constants, constants_end] = *kernel;
    if len != 0 {
        let kernel = Kernel {
            base,
            len,
            code: code..code_end,
            constants: constants..constants_end,
        };
        if let Some(compartment) = Compartment::resting_with(kernel)? {
            return Ok(compartment);
        }
    }
    Ok(Compartment::resting(SyscallTrap::Target)?)
}

/// The process's part of the kernel's memory.
pub(super) fn pool(len: u64, kernel: &[u64; 6]) -> std::io::Result<Pool> {
    Pool::open_with_window(len, kernel[1].max(len))
}

/// Why a thread that left its compartment asks the kernel for something, or does not.
pub(super) enum Next {
    /// It left its own code.
    Left(Exit),
    /// It asks for the piece of the kernel's memory from this byte ([`dsx_syscall::Request::Piece`]).
    Piece(u64),
    /// The kernel's process goes on with what it was at ([`dsx_syscall::Request::Outside`]).
    Outside,
    /// It goes on where it is.
    RunsOn,
}

/// One thread's way into the kernel's code.
#[derive(Default)]
pub(super) struct Inside {
    /// The address of the kernel's memory in its own process, and of the thread's word there. None
    /// until the thread's calls enter the kernel's code.
    door: Option<(u64, u64)>,
    /// The piece it asked for, and with it the fault that it leaves for once it has it, where that
    /// piece is the one its registers go to.
    wanted: Option<(u64, Option<(u64, u32)>)>,
    /// The piece it reached for last and has.
    reached: Option<u64>,
}

impl Inside {
    /// [`dsx_syscall::Reply::Enter`]: what the kernel hears of it, which is the host's number of
    /// this thread, and 0 when its calls go on leaving the compartment.
    pub(super) fn enter(
        &mut self,
        thread: &mut Thread,
        kernel: &[u64; 6],
        door: Door,
        compartment: &Compartment,
    ) -> Result<u64, Failure> {
        if !compartment.has_place_for_kernel() {
            return Ok(0);
        }
        thread.open(door)?;
        *self = Self {
            door: Some((kernel[0], door.state)),
            ..Self::default()
        };
        // SAFETY: the function only reads what this thread's number is.
        Ok(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }.into())
    }

    /// What comes of `exit`.
    pub(super) fn left(
        &mut self,
        process: &Process,
        thread: &Thread,
        exit: Exit,
    ) -> Result<Next, Failure> {
        match exit {
            Exit::KernelMemory { from } => {
                // Another thread may have got it meanwhile. One that is there and does not help has
                // no memory at that place.
                if !process.compartment.has_kernel(from) {
                    self.wanted = Some((from, None));
                    return Ok(Next::Piece(from));
                }
                if self.reached.replace(from) != Some(from) {
                    return Ok(Next::RunsOn);
                }
                self.leave(process, thread, 0, 0)
            }
            Exit::KernelFault { code, address, .. } => self.leave(process, thread, address, code),
            Exit::KernelStopped => self.leave(process, thread, 0, 0),
            exit => {
                self.reached = None;
                Ok(Next::Left(exit))
            }
        }
    }

    /// The kernel answered [`Next::Piece`], and the process has the piece if it could be given.
    /// With `go_on` the thread goes on with it in its compartment.
    pub(super) fn answered(
        &mut self,
        process: &Process,
        thread: &Thread,
        go_on: bool,
    ) -> Result<Next, Failure> {
        let Some((from, left)) = self.wanted.take() else {
            return Ok(Next::RunsOn);
        };
        if let Some((address, code)) = left {
            if !go_on {
                return Err("the kernel has no place for its own registers".into());
            }
            return self.leave(process, thread, address, code);
        }
        if !go_on {
            return self.leave(process, thread, 0, 0);
        }
        // No change takes the piece away meanwhile. One that did before this has the thread ask again.
        let _memory = process.memory.first();
        let compartment = &process.compartment;
        if process.pool.has_given(from) && !compartment.has_kernel(from) {
            // SAFETY: the piece is there until a change takes it away, which detaches it first
            // (`Compartment::release`).
            unsafe { compartment.attach_kernel(from, process.pool.address(from), VIEW as usize) }?;
        }
        Ok(Next::RunsOn)
    }

    /// Leaves the kernel's code where it is: all of its registers go into the kernel's memory.
    fn leave(
        &mut self,
        process: &Process,
        thread: &Thread,
        address: u64,
        code: u32,
    ) -> Result<Next, Failure> {
        self.reached = None;
        let (base, state) = self
            .door
            .ok_or("a thread is in the kernel's code with no way in")?;
        let Some(words) = thread.left_words(address, code)? else {
            return Err("a thread cannot leave on its way into the kernel's code or back".into());
        };
        let at = state - base;
        // It is attached, unless a change took it away since the thread entered.
        let _memory = process.memory.first();
        if !process.pool.has_given(at) {
            let from = at - at % VIEW;
            self.wanted = Some((from, Some((address, code))));
            return Ok(Next::Piece(from));
        }
        // SAFETY: the kernel keeps the words and the one before them for this thread, side by side in
        // one piece of its memory, which this process has while the lock is held.
        unsafe {
            let to = process.pool.address(at + WORDS_AT).cast::<AtomicU64>();
            for (index, word) in words.into_iter().enumerate() {
                (*to.add(index)).store(word, Ordering::Relaxed);
            }
            // Whoever sees that it left finds the words.
            (*process.pool.address(at).cast::<AtomicU32>()).store(OUTSIDE, Ordering::Release);
        }
        Ok(Next::Outside)
    }
}

const _: () = assert!(LEFT_WORDS * 8 + WORDS_AT as usize <= 256);
