//! A guest process's isolation compartment, and the delivery of its system calls to the
//! guest's kernel.
//!
//! Each guest process is one host process, and its code runs unmodified inside a compartment
//! the host's hypervisor keeps: the Windows Hypervisor Platform on Windows, KVM on Linux,
//! Hypervisor.framework on macOS. The compartment sees only the memory attached to it. When
//! the code makes a system call, the processor leaves the compartment and the call goes to the
//! guest's kernel, which runs as a host process of its own.
//!
//! - [`channel`]: the way a call takes from the guest process to the kernel's process and
//!   back.
//! - [`compartment`]: a compartment, the memory attached to it, and the threads that run in
//!   it.
//! - [`stop`]: the way the kernel's process asks a guest process to stop some of its threads.
//! - [`x86_64`]: what an x86-64 processor needs before it runs 64-bit user code with no
//!   kernel beside it, the same under every hypervisor.

// A compartment exists on the hosts whose hypervisor this package drives so far: the Windows
// Hypervisor Platform and Linux's KVM, for x86-64 processors. What a compartment is and how
// its threads take turns is the same under both (`partition`, `processors`); each host's file
// holds the hypervisor's calls. The channel and the line of stops are memory two processes
// share, the same on every processor, so they are built and tested on ARM64 too, which orders
// what others see of it less strictly.
#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
mod blocks;
#[cfg(any(windows, target_os = "linux"))]
pub mod channel;
#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
pub mod compartment;
pub mod extended;
#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
mod partition;
#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
mod processors;
#[cfg(target_os = "linux")]
#[path = "shared.linux.rs"]
mod shared;
#[cfg(any(windows, target_os = "linux"))]
pub mod stop;
#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
mod tables;
pub mod x86_64;

#[cfg(any(windows, target_os = "linux"))]
pub use channel::{Call, Channel, Frame, Reply, Request};
#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
pub use compartment::{Access, Compartment, Error, Exit, Pages, SyscallTrap, Thread};
#[cfg(any(windows, target_os = "linux"))]
pub use stop::Stops;
