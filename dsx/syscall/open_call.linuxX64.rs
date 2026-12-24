//! A call to the host's kernel that the kick may break off, made from inside the trap's handler
//! on an x86-64 processor.
//!
//! The handler runs with every signal held off, so a call it makes that waits would keep the
//! thread from its kernel for as long as it waits. Here the kick alone is let in, for this one
//! call. It may come at any moment, so the code between letting it in and the call is known by
//! its addresses: the kick's handler that finds the thread there, or at the call that its signal
//! broke off and set up to be made again, sends it past the call, which then failed with EINTR.
//! No kick is lost between the look and the wait, and none breaks off a call that is over: the
//! caller hears of one that came then beside the call's result.

use std::arch::global_asm;

// long dsx_open_call(const u64 call[7], u64 masks[3])
//
// `call` is the number and the six arguments, `masks` the signals held off during the call and
// after it, and then whether the kick came, 0 before the call. The two calls around it have the mark
// that the thread's filter looks for in their last argument; the call itself is as it is given.
global_asm!(
    ".pushsection .text.dsx_open_call, \"ax\", @progbits",
    ".hidden dsx_open_call",
    ".hidden dsx_open_call_from",
    ".hidden dsx_open_call_at",
    ".hidden dsx_open_call_over",
    ".hidden dsx_open_call_end",
    ".globl dsx_open_call, dsx_open_call_from, dsx_open_call_at",
    ".globl dsx_open_call_over, dsx_open_call_end",
    ".type dsx_open_call, @function",
    "dsx_open_call:",
    "push rbx",
    "push r12",
    "push r13",
    "mov rbx, rdi",
    "mov r12, rsi",
    // rt_sigprocmask(SIG_SETMASK, &masks[0], NULL, 8)
    "mov eax, 14",
    "mov edi, 2",
    "xor edx, edx",
    "mov r10d, 8",
    "movabs r9, {marked}",
    "syscall",
    "dsx_open_call_from:",
    "mov rax, [rbx]",
    "mov rdi, [rbx + 8]",
    "mov rsi, [rbx + 16]",
    "mov rdx, [rbx + 24]",
    "mov r10, [rbx + 32]",
    "mov r8, [rbx + 40]",
    "mov r9, [rbx + 48]",
    "dsx_open_call_at:",
    "syscall",
    "dsx_open_call_over:",
    "mov r13, rax",
    // rt_sigprocmask(SIG_SETMASK, &masks[1], NULL, 8)
    "mov eax, 14",
    "mov edi, 2",
    "lea rsi, [r12 + 8]",
    "xor edx, edx",
    "mov r10d, 8",
    "movabs r9, {marked}",
    "syscall",
    "mov rax, r13",
    "dsx_open_call_end:",
    "pop r13",
    "pop r12",
    "pop rbx",
    "ret",
    ".size dsx_open_call, . - dsx_open_call",
    ".popsection",
    marked = const crate::pass::MARKED,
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
    let address = |label: unsafe extern "C" fn()| label as *const () as libc::greg_t;
    let registers = &mut context.uc_mcontext.gregs;
    let at = registers[libc::REG_RIP as usize];
    if !(address(dsx_open_call_from)..=address(dsx_open_call_end)).contains(&at) {
        return false;
    }
    let masks = registers[libc::REG_R12 as usize] as *mut u64;
    // SAFETY: r12 holds the caller's `masks` between these addresses.
    unsafe { masks.add(2).write_volatile(1) };
    if at <= address(dsx_open_call_at) {
        registers[libc::REG_RIP as usize] = address(dsx_open_call_over);
        registers[libc::REG_RAX as usize] = -libc::greg_t::from(libc::EINTR);
    }
    true
}
