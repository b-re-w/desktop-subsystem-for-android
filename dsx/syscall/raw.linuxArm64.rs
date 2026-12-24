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
