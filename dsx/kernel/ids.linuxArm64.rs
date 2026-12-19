// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! The ID registers on Linux: a program's `mrs` of one traps, and the host's kernel answers it
//! with the value it lets programs see, when it says so with HWCAP_CPUID. It answers those of
//! CRm 0 and of CRm 2 to 7, and a read of any other one ends the program, so CRm 1 (the
//! registers of 32-bit code, which the kernel does not run) stays 0. Without HWCAP_CPUID, the
//! files of sysfs give MIDR_EL1 and REVIDR_EL1.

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

/// MIDR_EL1 and REVIDR_EL1 are at these places.
const MIDR: usize = 0;
const REVIDR: usize = 6;

pub(super) fn read() -> [u64; IDS] {
    let mut ids = [0u64; IDS];
    // SAFETY: no argument.
    let capabilities = unsafe { libc::getauxval(libc::AT_HWCAP) };
    if capabilities & libc::HWCAP_CPUID != 0 {
        row!(ids, 0);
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
