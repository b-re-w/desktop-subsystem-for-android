// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! The ID registers on Linux: a program's `mrs` of one traps, and the host's kernel answers it
//! with the value it lets programs see, when it says so with HWCAP_CPUID. It answers every one of
//! CRm 2 to 7, and of CRm 0 only MIDR_EL1, MPIDR_EL1 and REVIDR_EL1: a read of any other one,
//! the rest of CRm 0 included, is an undefined instruction and ends the program with SIGILL. So
//! the other places of CRm 0, which hold no register of their own, and CRm 1 (the registers of
//! 32-bit code, which the kernel does not run) stay 0. Without HWCAP_CPUID, the files of sysfs
//! give MIDR_EL1 and REVIDR_EL1.

use std::arch::asm;

use super::IDS;

/// Reads the register op0 3, op1 0, CRn 0, `crm`, `op2`.
macro_rules! id {
    ($crm:literal, $op2:literal) => {{
        let value: u64;
        // SAFETY: with HWCAP_CPUID the host's kernel answers the read; it changes nothing.
        unsafe {
            asm!(
                concat!("mrs {}, S3_0_C0_C", $crm, "_", $op2),
                out(reg) value,
                options(nomem, nostack, preserves_flags),
            )
        };
        value
    }};
}

/// Reads the eight registers of one CRm.
macro_rules! row {
    ($ids:ident, $crm:literal) => {
        $ids[$crm * 8] = id!($crm, 0);
        $ids[$crm * 8 + 1] = id!($crm, 1);
        $ids[$crm * 8 + 2] = id!($crm, 2);
        $ids[$crm * 8 + 3] = id!($crm, 3);
        $ids[$crm * 8 + 4] = id!($crm, 4);
        $ids[$crm * 8 + 5] = id!($crm, 5);
        $ids[$crm * 8 + 6] = id!($crm, 6);
        $ids[$crm * 8 + 7] = id!($crm, 7);
    };
}

/// What of the host's answers is not so for a guest process, as it is a process of the host's
/// kernel: these bits of these registers read 0.
///
/// - Pointer authentication (APA, API, GPA and GPI of ID_AA64ISAR1_EL1, GPA3 and APA3 of
///   ID_AA64ISAR2_EL1). The host's kernel gives each process keys of its own that nobody can set,
///   and a guest's fork goes on in another process with its maker's signed pointers. So a guest
///   process has the keys for addresses off, and the generic key, which cannot be turned off, is
///   not said to be there.
/// - The debug registers (ID_AA64DFR0_EL1). The host's kernel answers the same to every program,
///   whatever the processor has. How many a debugger gets it says in another way, which the
///   register then tells ([`super::debug`]).
const NOT_GIVEN: [(usize, u64); 3] = [
    (5 * 8, u64::MAX),
    (6 * 8 + 1, 0xff << 4 | 0xff << 24),
    (6 * 8 + 2, 0xff << 8),
];

/// Takes away what a guest process is not given.
fn given(mut ids: [u64; IDS]) -> [u64; IDS] {
    for (place, taken) in NOT_GIVEN {
        ids[place] &= !taken;
    }
    ids
}

/// MIDR_EL1, MPIDR_EL1 and REVIDR_EL1 are at these places, the only ones of CRm 0 that the
/// host's kernel answers.
const MIDR: usize = 0;
const MPIDR: usize = 5;
const REVIDR: usize = 6;

pub(super) fn read() -> [u64; IDS] {
    let mut ids = [0u64; IDS];
    // SAFETY: no argument.
    let capabilities = unsafe { libc::getauxval(libc::AT_HWCAP) };
    if capabilities & libc::HWCAP_CPUID != 0 {
        ids[MIDR] = id!(0, 0);
        ids[MPIDR] = id!(0, 5);
        ids[REVIDR] = id!(0, 6);
        row!(ids, 2);
        row!(ids, 3);
        row!(ids, 4);
        row!(ids, 5);
        row!(ids, 6);
        row!(ids, 7);
        return given(ids);
    }
    let file = |name: &str| {
        let path = format!("/sys/devices/system/cpu/cpu0/regs/identification/{name}");
        let text = std::fs::read_to_string(path).ok()?;
        let text = text.trim();
        u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok()
    };
    ids[MIDR] = file("midr_el1").unwrap_or(0);
    ids[REVIDR] = file("revidr_el1").unwrap_or(0);
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_a_guest_is_not_shown_signed_pointers_it_does_not_have() {
        let shown = given([u64::MAX; IDS]);
        // APA, API, GPA and GPI, then GPA3 and APA3: four bits each.
        for (register, field) in [(49, 4), (49, 8), (49, 24), (49, 28), (50, 8), (50, 12)] {
            assert_eq!(
                shown[register] >> field & 0xf,
                0,
                "{register} at bit {field}"
            );
        }
        assert_eq!(shown[40], 0, "the debug registers");
        // Everything beside them stays: the fields before and after, and every other register.
        assert_eq!(shown[49], !0xff00_0ff0);
        assert_eq!(shown[50], !0xff00);
        let others = (0..IDS).filter(|place| ![40, 49, 50].contains(place));
        assert!(others.into_iter().all(|place| shown[place] == u64::MAX));
    }

    #[test]
    fn fr48_the_linux_host_reads_the_id_registers_without_an_instruction_linux_refuses() {
        // A read of a place of CRm 0 that Linux does not answer ended the host process with
        // SIGILL, the first time the kernel asked (for its hardware breakpoints, as it starts).
        let ids = read();
        // Every ARM64 processor's MIDR_EL1 names its maker, and sysfs gives it where the reads
        // are not answered.
        assert_ne!((ids[MIDR] >> 24) & 0xff, 0, "MIDR_EL1 {:#x}", ids[MIDR]);
        // CRm 0 has no register but those three, and CRm 1 is not read.
        for (place, value) in ids.iter().enumerate().take(16) {
            if ![MIDR, MPIDR, REVIDR].contains(&place) {
                assert_eq!(*value, 0, "the ID register at {place}");
            }
        }
    }
}
