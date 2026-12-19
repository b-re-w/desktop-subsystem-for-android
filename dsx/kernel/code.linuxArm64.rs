// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! Linux lets a program clean and invalidate the caches by address itself, and read the size
//! of their lines (CTR_EL0), as compilers' own code for written instructions does.

use std::arch::asm;

/// The smallest line of the data and of the instruction caches, in bytes.
fn lines() -> (usize, usize) {
    let ctr: u64;
    // SAFETY: Linux lets a program read CTR_EL0; it changes nothing.
    unsafe { asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack, preserves_flags)) };
    (4 << ((ctr >> 16) & 0xf), 4 << (ctr & 0xf))
}

pub(super) fn written(at: usize, length: usize) {
    let (data, instructions) = lines();
    let end = at + length;
    let mut line = at & !(data - 1);
    while line < end {
        // SAFETY: cleaning a line of the process's own memory changes no value in it.
        unsafe { asm!("dc cvau, {}", in(reg) line, options(nostack, preserves_flags)) };
        line += data;
    }
    // SAFETY: a barrier changes nothing but the order of the accesses around it.
    unsafe { asm!("dsb ish", options(nostack, preserves_flags)) };
    let mut line = at & !(instructions - 1);
    while line < end {
        // SAFETY: forgetting instructions only has them fetched again.
        unsafe { asm!("ic ivau, {}", in(reg) line, options(nostack, preserves_flags)) };
        line += instructions;
    }
    // SAFETY: barriers change nothing but the order of the accesses around them.
    unsafe { asm!("dsb ish", "isb", options(nostack, preserves_flags)) };
}
