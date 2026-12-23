//! The processor's own counter, as the code in a compartment reads it: x86-64's time stamp
//! counter, or ARM64's virtual counter.
//!
//! A guest's program reads the time from a page the kernel keeps and from this counter, without
//! leaving its compartment. That is right only while the counter it reads is the one the
//! kernel's process reads, so each host says whether that holds, by how much a compartment's may
//! be behind, and when the counter is another one than before: after the computer slept.
//!
//! - Windows on x86-64 (`counter.mingwX64.rs`): a partition's counter has an offset from the
//!   host's that the hypervisor chooses and does not tell. Each processor of a compartment is
//!   brought behind the host's by no more than [`Counter::slack`], and says so in TSC_AUX.
//! - macOS (`counter.macosArm64.rs`): the hypervisor gives a compartment the very counter
//!   `mach_absolute_time` reads.
//! - Windows on ARM64: the platform gives a program neither the offset nor a way to say beside
//!   the counter whether it is still right, so there is none.
//! - Linux needs none: the guest's code reads the host's clock with the host's own function.

/// The counter of this host.
#[derive(Debug, Clone, Copy)]
pub struct Counter {
    /// How often it counts in a second.
    pub frequency: u64,
    /// How many counts a compartment's may be behind the host's, with room for how far the
    /// counters of the computer's own processors are apart.
    pub slack: u64,
    /// What a processor whose counter was looked at says beside it until the computer sleeps:
    /// never 0, and another number after each sleep.
    pub epoch: fn() -> u32,
    /// What the host's says now.
    pub now: fn() -> u64,
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "counter.mingwX64.rs"]
pub(crate) mod host;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "counter.macosArm64.rs"]
mod host;

/// The counter that the code in a compartment and the kernel's process both read. `None` where
/// this computer cannot vouch for one: programs then ask the kernel for the time.
pub fn of_this_host() -> Option<Counter> {
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    return host::counter();
    #[cfg(not(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    None
}
