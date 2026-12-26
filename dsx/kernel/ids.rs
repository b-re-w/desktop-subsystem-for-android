// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! The ID registers of the host's ARM64 processor, which an ARM64 kernel gives its programs as
//! the processor they run on.
//!
//! They are the 64 registers with op0 3, op1 0 and CRn 0 (MIDR_EL1, MPIDR_EL1, REVIDR_EL1,
//! ID_AA64PFR0_EL1 and the rest), each at CRm * 8 + op2. A program of the host learns them as
//! its system lets it: Windows keeps them in its registry, and Linux answers a program's read of
//! them itself. One it cannot learn is 0, as a register the processor does not have reads.

#[cfg_attr(windows, path = "ids.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "ids.linuxArm64.rs")]
#[cfg_attr(target_os = "macos", path = "ids.macosArm64.rs")]
mod host;

/// How many ID registers there are.
pub(crate) const IDS: usize = 64;

/// Where ID_AA64DFR0_EL1 is, which says the processor's debug registers.
pub(crate) const DEBUG: usize = 5 * 8;

/// ID_AA64DFR0_EL1 of a processor with this many breakpoints and watchpoints, and nothing else for
/// a debugger. With none of either it is 0, as where nothing is known of them.
pub(crate) fn debug(breakpoints: u8, watchpoints: u8) -> u64 {
    /// The debug architecture of ARMv8, the first there is.
    const ARMV8: u64 = 6;
    if breakpoints == 0 || watchpoints == 0 {
        return 0;
    }
    let field = |count: u8| u64::from(count.min(16) - 1);
    ARMV8 | field(breakpoints) << 12 | field(watchpoints) << 20
}

/// The host processor's ID registers, as a program of the host sees them.
pub(crate) fn read() -> [u64; IDS] {
    host::read()
}

#[cfg(test)]
mod tests {
    use super::debug;

    #[test]
    fn fr49_the_debug_register_says_how_many_breakpoints_the_host_gives() {
        // One less than the count, in bits 12 to 15 and 20 to 23.
        assert_eq!(debug(6, 4), 0x0030_5006);
        assert_eq!(debug(16, 16), 0x00f0_f006);
        assert_eq!(debug(0, 0), 0);
    }
}
