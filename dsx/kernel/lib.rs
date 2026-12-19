//! The guest's real kernel as a host process.
//!
//! The kernel is built from its own source with one new architecture (`linux/arch/hosted/`),
//! which makes it an ordinary position independent image of x86-64 code that begins at
//! address 0. The host process puts it wherever its address space has room, applies its
//! relocations, and calls its entry point with a table of what the host gives it.
//!
//! - [`image`]: reading the kernel's image and placing it in memory.
//! - [`fault`]: a fault in the kernel's code, taken and reported instead of ending the process.
//! - `interrupt`: interrupts that reach a processor while it runs the kernel's own code.
//! - [`links`]: connections between programs of the guest and programs of the host, also those
//!   in this process ([`links::served`]).
//! - [`listens`]: where others connect to a program of the guest.
//! - [`networks`]: the host's addresses, for the guest's programs that ask.
//! - [`owners`]: which of the kernel's pages live in the memory of a guest process.
//! - `shown`: the pages of host files that the kernel has among its own.
//! - `time`: the clock, the timer and the waiting that the host gives the kernel.
//! - [`spaces`]: the address spaces of the guest's processes, as the kernel's host keeps them.
//! - [`start`]: placing the kernel, handing it the host's table and entering it.
//!
//! The kernel is x86-64 code that runs as it is, so entering it is for x86-64 hosts. A host
//! with another processor needs a compartment for the kernel too, which is not written.

pub mod datagrams;
pub mod echoes;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
pub mod fault;
pub mod gpu;
pub mod image;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
mod interrupt;
pub mod links;
pub mod listens;
pub mod networks;
#[cfg(any(windows, target_os = "linux"))]
pub mod owners;
pub mod pressure;
#[cfg(any(windows, target_os = "linux"))]
pub mod shown;
#[cfg(any(windows, target_os = "linux"))]
pub mod spaces;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
pub mod start;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
mod time;
