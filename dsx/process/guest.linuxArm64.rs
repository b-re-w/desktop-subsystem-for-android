//! What moves the program among the host's pages ([`super::place`]) on an ARM64 processor.

use super::{call, Op};

// Carries out a plan's steps, then sets the stack pointer and jumps on. It uses no memory but
// the plan's and no stack, and refers to nothing by address, so it runs as well from a copy of
// its bytes anywhere, and from the program's copy before that is relocated. A step that fails
// ends the process with the status of a guest process that could not run.
std::arch::global_asm!(
    ".pushsection .text.dsx_hop,\"ax\",@progbits",
    ".globl dsx_hop",
    ".hidden dsx_hop",
    ".globl dsx_hop_end",
    ".hidden dsx_hop_end",
    ".p2align 4",
    "dsx_hop:",
    "mov x19, x0",
    "ldp x20, x21, [x19]",
    "2:",
    "cbz x21, 5f",
    "ldr x9, [x20]",
    "cmp x9, #1",
    "b.eq 3f",
    "cmp x9, #2",
    "b.eq 4f",
    "ldr x8, [x20, #8]",
    "ldp x0, x1, [x20, #16]",
    "ldp x2, x3, [x20, #32]",
    "ldp x4, x5, [x20, #48]",
    "svc #0",
    "cmn x0, #4095",
    "b.hs 9f",
    "b 6f",
    "3:",
    "ldp x0, x1, [x20, #16]",
    "ldr x2, [x20, #32]",
    "7:",
    "cbz x2, 6f",
    "ldrb w9, [x1], #1",
    "strb w9, [x0], #1",
    "sub x2, x2, #1",
    "b 7b",
    "4:",
    "ldp x0, x1, [x20, #16]",
    "8:",
    "cbz x1, 6f",
    "strb wzr, [x0], #1",
    "sub x1, x1, #1",
    "b 8b",
    "6:",
    "add x20, x20, #64",
    "sub x21, x21, #1",
    "b 2b",
    "5:",
    "ldp x9, x10, [x19, #16]",
    "ldr x0, [x19, #32]",
    "mov sp, x9",
    "mov x29, xzr",
    "mov x30, xzr",
    "br x10",
    // A call failed: its step's line (the plan's messages, 16 bytes a step) gets the error's
    // number in its last three digits before the newline, and goes to the plan's report.
    "9:",
    "neg x9, x0",
    "ldr x10, [x19]",
    "sub x10, x20, x10",
    "ldr x11, [x19, #40]",
    "add x10, x11, x10, lsr #2",
    "ldp x1, x2, [x10]",
    "cbz x2, 15f",
    "add x11, x1, x2",
    "sub x11, x11, #2",
    "mov x12, #3",
    "13:",
    "and x13, x9, #15",
    "add x13, x13, #48",
    "cmp x13, #58",
    "b.lo 14f",
    "add x13, x13, #39",
    "14:",
    "strb w13, [x11], #-1",
    "lsr x9, x9, #4",
    "subs x12, x12, #1",
    "b.ne 13b",
    "ldr x0, [x19, #48]",
    "mov x8, #64",
    "svc #0",
    "15:",
    "mov x0, #125",
    "mov x8, #94",
    "svc #0",
    "brk #1",
    "dsx_hop_end:",
    ".popsection",
);

/// The signature the C library registers a thread's restartable sequences with.
pub(super) const SIGNATURE: u32 = 0xd428_bc00;

/// The thread pointer: where the C library's block for this thread is.
pub(super) fn thread_pointer() -> u64 {
    let thread: u64;
    // SAFETY: reads a register that a program may read.
    unsafe {
        std::arch::asm!("mrs {}, tpidr_el0", out(reg) thread, options(nomem, nostack, preserves_flags))
    };
    thread
}

/// Turns the process's keys for signing pointers off before any code of the C library or of the
/// guest signs one. The keys are the host process's own and the host lets nobody set them, while
/// a guest's fork goes on in another host process: what its maker's code signed there would not
/// be authentic here. With the keys off, the processor passes over both. The threads the process
/// makes later have them off too.
pub(super) fn before_start() -> Option<Op> {
    // SAFETY: the call only reads this process's auxiliary vector.
    let has = unsafe { libc::getauxval(libc::AT_HWCAP) } & libc::HWCAP_PACA != 0;
    has.then(|| {
        call(
            libc::SYS_prctl,
            [crate::keys::SET_ENABLED, crate::keys::ADDRESS, 0, 0, 0, 0],
        )
    })
}

/// The least length of a line of an ARM64 processor's caches.
const LINE: u64 = 16;

/// Has the processors fetch the `len` bytes of code written at `at`, which starts a line: they
/// are written back to where instructions are read from, and what was read there is dropped.
pub(super) fn code_written(at: u64, len: u64) {
    // SAFETY: the bytes are mapped, as they were just written; the instructions change none.
    unsafe {
        for line in (at..at + len).step_by(LINE as usize) {
            std::arch::asm!("dc cvau, {}", in(reg) line, options(nostack, preserves_flags));
        }
        std::arch::asm!("dsb ish", options(nostack, preserves_flags));
        for line in (at..at + len).step_by(LINE as usize) {
            std::arch::asm!("ic ivau, {}", in(reg) line, options(nostack, preserves_flags));
        }
        std::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
    }
}
