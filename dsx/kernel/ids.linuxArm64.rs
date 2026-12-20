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
        return ids;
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
