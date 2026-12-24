//! `syscall` on an x86-64 processor.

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
    // SAFETY: the caller's contract; `syscall` changes rcx and r11 and nothing else.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") arguments[0],
            in("rsi") arguments[1],
            in("rdx") arguments[2],
            in("r10") arguments[3],
            in("r8") arguments[4],
            in("r9") arguments[5],
            lateout("rcx") _,
            lateout("r11") _,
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
    // SAFETY: the caller's contract; a store is seen by others before what follows it is.
    unsafe {
        asm!(
            "mov dword ptr [{left}], 1",
            "test {rings}, {rings}",
            "jz 2f",
            "syscall",
            "2:",
            "mov eax, 60",
            "xor edi, edi",
            "syscall",
            "jmp 2b",
            left = in(reg) left,
            rings = in(reg) rings,
            in("rax") libc::SYS_write,
            in("rdi") ring[0],
            in("rsi") ring[1],
            in("rdx") ring[2],
            in("r9") mark,
            options(noreturn, nostack),
        );
    }
}
