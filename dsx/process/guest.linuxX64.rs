//! What moves the program among the host's pages ([`super::place`]) on an x86-64 processor.

use super::Op;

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
    "mov r12, rdi",
    "mov r13, [r12]",
    "mov r14, [r12 + 8]",
    "2:",
    "test r14, r14",
    "jz 5f",
    "mov rax, [r13]",
    "cmp rax, 1",
    "je 3f",
    "cmp rax, 2",
    "je 4f",
    "mov rax, [r13 + 8]",
    "mov rdi, [r13 + 16]",
    "mov rsi, [r13 + 24]",
    "mov rdx, [r13 + 32]",
    "mov r10, [r13 + 40]",
    "mov r8, [r13 + 48]",
    "mov r9, [r13 + 56]",
    "syscall",
    "cmp rax, -4095",
    "jae 9f",
    "jmp 6f",
    "3:",
    "mov rdi, [r13 + 16]",
    "mov rsi, [r13 + 24]",
    "mov rcx, [r13 + 32]",
    "cld",
    "rep movsb",
    "jmp 6f",
    "4:",
    "mov rdi, [r13 + 16]",
    "mov rcx, [r13 + 24]",
    "xor eax, eax",
    "cld",
    "rep stosb",
    "6:",
    "add r13, 64",
    "dec r14",
    "jmp 2b",
    "5:",
    "mov rsp, [r12 + 16]",
    "mov rax, [r12 + 24]",
    "mov rdi, [r12 + 32]",
    "xor edx, edx",
    "jmp rax",
    // A call failed: its step's line (the plan's messages, 16 bytes a step) gets the error's
    // number in its last three digits before the newline, and goes to the plan's report.
    "9:",
    "neg rax",
    "mov rbx, r13",
    "sub rbx, [r12]",
    "shr rbx, 2",
    "add rbx, [r12 + 40]",
    "mov rsi, [rbx]",
    "mov rdx, [rbx + 8]",
    "test rdx, rdx",
    "jz 8f",
    "lea rdi, [rsi + rdx - 2]",
    "mov ecx, 3",
    "7:",
    "mov r8, rax",
    "and r8d, 15",
    "add r8d, 48",
    "cmp r8d, 58",
    "jb 11f",
    "add r8d, 39",
    "11:",
    "mov byte ptr [rdi], r8b",
    "shr rax, 4",
    "dec rdi",
    "dec ecx",
    "jnz 7b",
    "mov rdi, [r12 + 48]",
    "mov eax, 1",
    "syscall",
    "8:",
    "mov edi, 125",
    "mov eax, 231",
    "syscall",
    "ud2",
    "dsx_hop_end:",
    ".popsection",
);

/// The signature the C library registers a thread's restartable sequences with.
pub(super) const SIGNATURE: u32 = 0x5305_3053;

/// The thread pointer: where the C library's block for this thread is.
pub(super) fn thread_pointer() -> u64 {
    let thread: u64;
    // SAFETY: reads the first word of the thread's control block, which is its own address.
    unsafe {
        std::arch::asm!("mov {}, fs:0", out(reg) thread, options(nostack, readonly, preserves_flags))
    };
    thread
}

/// What the program's copy needs done before its C library starts: nothing here.
pub(super) fn before_start() -> Option<Op> {
    None
}

/// An x86-64 processor fetches what was written: nothing is left to do.
pub(super) fn code_written(_at: u64, _len: u64) {}
