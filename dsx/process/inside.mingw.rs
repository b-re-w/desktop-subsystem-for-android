//! The kernel's own code in a guest process's compartment, on a processor for which that is not
//! written: no thread ever enters it.
//!
//! On ARM64 the code would run at EL1. Its entry is the table of VBAR_EL1, the program's memory is
//! led to by TTBR0_EL1 and the kernel's by TTBR1_EL1, and PAN, PXN and SSBS are what SMAP, SMEP and
//! the like are here.

use super::{Failure, Process};
use dsx_memory::Pool;
use dsx_syscall::{Channel, Compartment, Exit, SyscallTrap, Thread};

/// The process's compartment.
pub(super) fn compartment(_kernel: &[u64; crate::start::KERNEL]) -> Result<Compartment, Failure> {
    Ok(Compartment::resting(SyscallTrap::Target)?)
}

/// The process's part of the kernel's memory. No place is reserved for it here: `_at` is 0.
///
/// # Safety
///
/// None: another host's needs one.
pub(super) unsafe fn pool(
    _at: u64,
    len: u64,
    _kernel: &[u64; crate::start::KERNEL],
) -> std::io::Result<Pool> {
    Pool::open(len)
}

/// Another host thread hands over what a thread was at that is gone: no thread is at the kernel's work, and
/// what else it held of this process nobody knows.
pub(super) fn takes_over(_process: &Process, _place: usize, _door: u64) -> Result<bool, Failure> {
    Ok(false)
}

/// Why a thread that left its compartment asks the kernel for something, or does not.
#[allow(dead_code)]
pub(super) enum Next {
    /// It left its own code.
    Left(Exit),
    /// It asks for the piece of the kernel's memory from this byte.
    Piece(u64),
    /// The kernel's process goes on with what it was at.
    Outside,
    /// It goes on where it is.
    RunsOn,
}

/// One thread's way into the kernel's code, which there is none of.
#[derive(Default)]
pub(super) struct Inside {}

impl Inside {
    /// Before the thread runs. No code but its own hears of its touches.
    pub(super) fn runs(&self, _process: &Process, _thread: &mut Thread) {}

    /// What comes of `exit`.
    pub(super) fn left(
        &mut self,
        _process: &Process,
        _channel: &Channel,
        _thread: &mut Thread,
        exit: Exit,
    ) -> Result<Next, Failure> {
        Ok(Next::Left(exit))
    }

    /// The kernel answered what no thread asks here.
    pub(super) fn answered(
        &mut self,
        _process: &Process,
        _channel: &Channel,
        _thread: &Thread,
        _go_on: bool,
    ) -> Result<Next, Failure> {
        Ok(Next::RunsOn)
    }
}
