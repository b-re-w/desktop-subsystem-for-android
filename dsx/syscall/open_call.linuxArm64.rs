//! A call to the host's kernel that the kick may break off, made from inside the trap's handler
//! on an ARM64 processor. The one of x86-64 (`open_call.linuxX64.rs`) says how; only the
//! instructions differ.

use std::arch::global_asm;

// long dsx_open_call(const u64 call[7], u64 masks[3])
//
// `call` is the number and the six arguments, `masks` the signals held off during the call and
// after it, and then whether the kick came, 0 before the call. The two calls around it have the mark
// that the thread's filter looks for in their last argument; the call itself is as it is given.
global_asm!(
    ".pushsection .text.dsx_open_call, \"ax\", @progbits",
    ".balign 4",
    ".hidden dsx_open_call",
    ".hidden dsx_open_call_from",
    ".hidden dsx_open_call_at",
    ".hidden dsx_open_call_over",
    ".hidden dsx_open_call_end",
    ".globl dsx_open_call, dsx_open_call_from, dsx_open_call_at",
    ".globl dsx_open_call_over, dsx_open_call_end",
    ".type dsx_open_call, @function",
    "dsx_open_call:",
    "stp x19, x20, [sp, #-32]!",
    "str x21, [sp, #16]",
    "mov x19, x0",
    "mov x20, x1",
    // rt_sigprocmask(SIG_SETMASK, &masks[0], NULL, 8)
    "mov x8, #135",
    "mov x0, #2",
    "mov x2, #0",
    "mov x3, #8",
    "movz x5, #{low}, lsl #32",
    "movk x5, #{high}, lsl #48",
    "svc #0",
    "dsx_open_call_from:",
    "ldr x8, [x19]",
    "ldp x0, x1, [x19, #8]",
    "ldp x2, x3, [x19, #24]",
    "ldp x4, x5, [x19, #40]",
    "dsx_open_call_at:",
    "svc #0",
    "dsx_open_call_over:",
    "mov x21, x0",
    // rt_sigprocmask(SIG_SETMASK, &masks[1], NULL, 8)
    "mov x8, #135",
    "mov x0, #2",
    "add x1, x20, #8",
    "mov x2, #0",
    "mov x3, #8",
    "movz x5, #{low}, lsl #32",
    "movk x5, #{high}, lsl #48",
    "svc #0",
    "mov x0, x21",
    "dsx_open_call_end:",
    "ldr x21, [sp, #16]",
    "ldp x19, x20, [sp], #32",
    "ret",
    ".size dsx_open_call, . - dsx_open_call",
    ".popsection",
    low = const crate::pass::MARKED >> 32 & 0xffff,
    high = const crate::pass::MARKED >> 48,
);

extern "C" {
    pub(super) fn dsx_open_call(call: *const u64, masks: *mut u64) -> u64;
    fn dsx_open_call_from();
    fn dsx_open_call_at();
    fn dsx_open_call_over();
    fn dsx_open_call_end();
}

/// Whether the kick, whose handler has `context`, found the thread in [`dsx_open_call`]: it then
/// has nothing more to do but to say that it came. A call not made yet, or that the kick broke off,
/// has failed with EINTR.
pub(super) fn kicked(context: &mut libc::ucontext_t) -> bool {
    let address = |label: unsafe extern "C" fn()| label as *const () as u64;
    let at = context.uc_mcontext.pc;
    if !(address(dsx_open_call_from)..=address(dsx_open_call_end)).contains(&at) {
        return false;
    }
    let masks = context.uc_mcontext.regs[20] as *mut u64;
    // SAFETY: x20 holds the caller's `masks` between these addresses.
    unsafe { masks.add(2).write_volatile(1) };
    if at <= address(dsx_open_call_at) {
        context.uc_mcontext.pc = address(dsx_open_call_over);
        context.uc_mcontext.regs[0] = -i64::from(libc::EINTR) as u64;
    }
    true
}
