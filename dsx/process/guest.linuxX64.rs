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
    "9:",
    "mov edi, 125",
    "mov eax, 231",
    "syscall",
    "ud2",
    "dsx_hop_end:",
    ".popsection",
);

/// What the program's copy needs done before its C library starts: nothing here.
pub(super) fn before_start() -> Option<Op> {
    None
}

/// An x86-64 processor fetches what was written: nothing is left to do.
pub(super) fn code_written(_at: u64, _len: u64) {}
