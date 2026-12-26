//! What the kernel's program ends with, for the service to tell whose failure an end is. Every
//! host has these, one that cannot run a guest's processes as well.

/// The kernel powered off.
pub const HALTED: u8 = 0;
/// The kernel panicked (`HOSTED_HALT_PANIC`).
pub const PANICKED: u8 = 2;
/// The kernel's own code faulted.
pub const FAULTED: u8 = 3;
/// This computer could not run the kernel: nothing of it ran.
pub const NOT_RUN: u8 = 4;
/// The file given is no kernel this program can run, on any computer.
pub const UNUSABLE: u8 = 5;
/// The host refused the running kernel memory it cannot go on without.
pub const HOST_REFUSED: u8 = 6;
/// The guest asked to start again (`HOSTED_HALT_RESTART`): the kernel ended by itself, as in
/// [`HALTED`].
pub const RESTARTED: u8 = 7;

/// A guest process was ended without notice in the middle of the kernel's work, which nobody could finish
/// ([`crate::ending`]): the guest is to be started again.
pub const CUT: u8 = 8;

/// The codes that mean the kernel ran and ended by itself. Every other end is the host's
/// doing: a program the host ends has 1, a signal's or an exception's code. The kernel halts
/// with 1 only where the program and the kernel do not belong together.
pub const KERNELS_OWN: [u8; 4] = [HALTED, RESTARTED, PANICKED, FAULTED];
