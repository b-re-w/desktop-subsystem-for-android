//! `svc` on an ARM64 processor.

use std::arch::asm;

/// A call to the host's kernel, and what that returned: a value, or an error's number negated. It
/// touches nothing of the C library, which keeps its error in the thread's own data.
///
/// # Safety
///
/// The call is one the caller answers for.
#[inline(always)]
pub(crate) unsafe fn raw(number: u64, arguments: [u64; 6]) -> u64 {
    let result: u64;
    // SAFETY: the caller's contract; the kernel changes x0, and of the vector registers no part
    // that a call keeps.
    unsafe {
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") arguments[0] => result,
            in("x1") arguments[1],
            in("x2") arguments[2],
            in("x3") arguments[3],
            in("x4") arguments[4],
            in("x5") arguments[5],
            options(nostack),
        );
    }
    result
}

/// Stores 1 at `left`, makes the write `ring` if `rings` is not 0, and ends the thread, with `mark` as
/// both calls' last argument. All of it is in registers from the store on.
///
/// # Safety
///
/// As [`super::leave`].
pub(super) unsafe fn leave(left: *const u32, ring: [u64; 3], rings: u64, mark: u64) -> ! {
    // SAFETY: the caller's contract; what the thread did before is seen by whoever sees the store.
    unsafe {
        asm!(
            "mov w6, #1",
            "stlr w6, [{left}]",
            "cbz {rings}, 2f",
            "svc #0",
            "2:",
            "mov x8, #93",
            "mov x0, #0",
            "svc #0",
            "b 2b",
            left = in(reg) left,
            rings = in(reg) rings,
            in("x8") libc::SYS_write,
            in("x0") ring[0],
            in("x1") ring[1],
            in("x2") ring[2],
            in("x5") mark,
            in("x6") 0u64,
            options(noreturn, nostack),
        );
    }
}
