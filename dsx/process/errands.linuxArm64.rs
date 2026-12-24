//! The instructions of a thread that makes the calls it is told to ([`super`]), on an ARM64
//! processor. Those of x86-64 (`errands.linuxX64.rs`) say how; only the registers differ.

// The page is in x19, the turn it saw last in w20, the pipe in x21. While it carries orders out,
// x22 counts those left and x23 is at the next, then at the bell to ring; while it waits awake, x23 is
// when it began to. How many were left when one failed last is in x25. The stack pointer is 0 all along: a thread that comes back from a call with another
// one is new, and goes on at 7. The calls that are no order's have the mark in x5 by which the filter of
// a guest's thread knows them.
use dsx_syscall::pass::MARKED;

std::arch::global_asm!(
    ".pushsection .text.dsx_errands,\"ax\",@progbits",
    ".globl dsx_errands",
    ".hidden dsx_errands",
    ".type dsx_errands, @function",
    ".balign 4",
    // void dsx_errands(page, turn, pipe)
    "dsx_errands:",
    "mov x19, x0",
    "mov w20, w1",
    "mov x21, x2",
    "mov x9, #0",
    "mov sp, x9",
    "2:",
    // Before the orders it stands for are read.
    "ldar w9, [x19]",
    "cmp w9, w20",
    "b.ne 3f",
    // futex(page, FUTEX_WAIT, turn, NULL)
    "mov x8, #98",
    "mov x0, x19",
    "mov x1, #0",
    "mov w2, w20",
    "mov x3, #0",
    "movz x5, #{low}, lsl #32",
    "movk x5, #{high}, lsl #48",
    "svc #0",
    // Woken, maybe before its orders are there: it waits awake for them as long as the page says.
    "isb",
    "mrs x23, cntvct_el0",
    "12:",
    "ldr w9, [x19]",
    "cmp w9, w20",
    "b.ne 2b",
    "yield",
    "isb",
    "mrs x9, cntvct_el0",
    "sub x9, x9, x23",
    "ldr x10, [x19, #16]",
    "cmp x9, x10",
    "b.lo 12b",
    "b 2b",
    "3:",
    "mov w20, w9",
    "ldr x22, [x19, #8]",
    "add x23, x19, #64",
    "cbz x22, 17f",
    "4:",
    "ldr x8, [x23]",
    "ldp x0, x1, [x23, #8]",
    "ldp x2, x3, [x23, #24]",
    "ldp x4, x5, [x23, #40]",
    "svc #0",
    "mov x9, sp",
    "cbnz x9, 7f",
    "add x23, x23, #64",
    "cmn x0, #4095",
    "b.hs 5f",
    "subs x22, x22, #1",
    "b.ne 4b",
    // Which bell to ring is read after the answer is said: whoever finds no answer yet may ask for it.
    // One that is there for the next errand already rings once more, which is no harm.
    "add x23, x19, #24",
    "b 16f",
    "5:",
    "mov x25, x22",
    "add x23, x19, #40",
    // The result as a length of 11 bits, and one more with the rest where that is not 0, which the
    // first says with its bit 11: an error, a small value, or 0 for a large one.
    "16:",
    "add x22, x0, #1024",
    "lsr x9, x22, #23",
    "cbz x9, 6f",
    "mov x22, #0",
    "6:",
    "and x2, x22, #0x7ff",
    "lsr x22, x22, #11",
    "cbz x22, 13f",
    "orr x2, x2, #0x800",
    "13:",
    "mov x8, #64",
    "mov x0, x21",
    "mov x1, x19",
    "add x2, x2, #1",
    "svc #0",
    // Nobody is there to read it, and nobody tells the thread anything any more: exit(0)
    "tbnz x0, #63, 15f",
    "cbz x22, 14f",
    "mov x8, #64",
    "mov x0, x21",
    "mov x1, x19",
    "add x2, x22, #1",
    "svc #0",
    "14:",
    "dmb ish",
    "ldr x23, [x23]",
    "cbz x23, 2b",
    "mov x8, #64",
    "mov x0, x23",
    "add x1, x19, #32",
    "mov x2, #8",
    "svc #0",
    "b 2b",
    // No order at all: how many were left when one failed last.
    "17:",
    "mov x0, x25",
    "add x23, x19, #24",
    "b 16b",
    // A new thread. It takes its filters one by one, and touches its stack only after.
    "7:",
    "add x24, x19, #4096",
    "ldr x22, [x24]",
    "add x23, x24, #16",
    "8:",
    "cbz x22, 9f",
    // seccomp(SECCOMP_SET_MODE_FILTER, 0, program)
    "mov x8, #277",
    "mov x0, #1",
    "mov x1, #0",
    "mov x2, x23",
    "movz x5, #{low}, lsl #32",
    "movk x5, #{high}, lsl #48",
    "svc #0",
    "cbnz x0, 10f",
    "add x23, x23, #16",
    "sub x22, x22, #1",
    "b 8b",
    "9:",
    "ldr x9, [x24, #8]",
    "mov x0, sp",
    "mov x29, #0",
    "mov x30, #0",
    "br x9",
    // Without its filters it runs nothing: exit_group(125)
    "10:",
    "mov x8, #94",
    "mov x0, #125",
    "movz x5, #{low}, lsl #32",
    "movk x5, #{high}, lsl #48",
    "svc #0",
    "udf #0",
    "15:",
    "mov x8, #93",
    "mov x0, #0",
    "movz x5, #{low}, lsl #32",
    "movk x5, #{high}, lsl #48",
    "svc #0",
    "udf #0",
    ".size dsx_errands, . - dsx_errands",
    ".popsection",
    low = const MARKED >> 32 & 0xffff,
    high = const MARKED >> 48,
);

/// The processor's counter, as the thread reads it.
pub(super) fn counter() -> u64 {
    let now: u64;
    // SAFETY: Linux lets every program read it, and it changes nothing.
    unsafe { std::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) now, options(nomem, nostack)) };
    now
}

/// As the one of x86-64 (`errands.linuxX64.rs`).
///
/// # Safety
///
/// As there.
pub(super) unsafe fn begin(flags: u64, page: u64, turn: u32, pipe: i32) -> i64 {
    let made: i64;
    // SAFETY: the caller's contract. The new thread has the caller's stack pointer until its
    // first instructions put 0 there, and none of them uses it.
    unsafe {
        std::arch::asm!(
            "svc #0",
            "cbnz x0, 2f",
            "mov x0, x9",
            "mov x1, x10",
            "mov x2, x11",
            "b {errands}",
            "2:",
            errands = sym super::dsx_errands,
            in("x8") libc::SYS_clone,
            inlateout("x0") flags => made,
            inlateout("x1") 0u64 => _,
            inlateout("x2") 0u64 => _,
            in("x3") 0u64,
            in("x4") 0u64,
            in("x9") page,
            in("x10") u64::from(turn),
            in("x11") pipe as u64,
            options(nostack),
        );
    }
    made
}
