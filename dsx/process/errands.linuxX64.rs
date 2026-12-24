//! The instructions of a thread that makes the calls it is told to ([`super`]), on an x86-64
//! processor.

// The page is in rbx, the turn it saw last in r12, the pipe in r13. While it carries orders out,
// r14 counts those left and r15 is at the next, then at the bell to ring; while it waits awake, r15 is
// when it began to. How many were left when one failed last is in rbp. The stack pointer is 0 all along: a thread that comes back from a call with another
// one is new, and goes on at 7. The calls that are no order's have the mark in r9 by which the filter of
// a guest's thread knows them.
use dsx_syscall::pass::MARKED;

std::arch::global_asm!(
    ".pushsection .text.dsx_errands,\"ax\",@progbits",
    ".globl dsx_errands",
    ".hidden dsx_errands",
    ".type dsx_errands, @function",
    ".p2align 4",
    // void dsx_errands(page, turn, pipe)
    "dsx_errands:",
    "mov rbx, rdi",
    "mov r12d, esi",
    "mov r13, rdx",
    "xor esp, esp",
    "2:",
    "mov eax, [rbx]",
    "cmp eax, r12d",
    "jne 3f",
    // futex(page, FUTEX_WAIT, turn, NULL)
    "mov eax, 202",
    "mov rdi, rbx",
    "xor esi, esi",
    "mov edx, r12d",
    "xor r10d, r10d",
    "movabs r9, {marked}",
    "syscall",
    // Woken, maybe before its orders are there: it waits awake for them as long as the page says.
    "rdtsc",
    "shl rdx, 32",
    "or rax, rdx",
    "mov r15, rax",
    "12:",
    "cmp [rbx], r12d",
    "jne 2b",
    "pause",
    "rdtsc",
    "shl rdx, 32",
    "or rax, rdx",
    "sub rax, r15",
    "cmp rax, [rbx + 16]",
    "jb 12b",
    "jmp 2b",
    "3:",
    "mov r12d, eax",
    "mov r14, [rbx + 8]",
    "lea r15, [rbx + 64]",
    "test r14, r14",
    "jz 17f",
    "4:",
    "mov rax, [r15]",
    "mov rdi, [r15 + 8]",
    "mov rsi, [r15 + 16]",
    "mov rdx, [r15 + 24]",
    "mov r10, [r15 + 32]",
    "mov r8, [r15 + 40]",
    "mov r9, [r15 + 48]",
    "syscall",
    "test rsp, rsp",
    "jnz 7f",
    "add r15, 64",
    "cmp rax, -4095",
    "jae 5f",
    "dec r14",
    "jnz 4b",
    // Which bell to ring is read after the answer is said: whoever finds no answer yet may ask for it.
    // One that is there for the next errand already rings once more, which is no harm.
    "lea r15, [rbx + 24]",
    "jmp 16f",
    "5:",
    "mov rbp, r14",
    "lea r15, [rbx + 40]",
    // The result as a length of 11 bits, and one more with the rest where that is not 0, which the
    // first says with its bit 11: an error, a small value, or 0 for a large one.
    "16:",
    "lea r14, [rax + 1024]",
    "cmp r14, 0x7fffff",
    "jbe 6f",
    "xor r14d, r14d",
    "6:",
    "mov edx, r14d",
    "and edx, 0x7ff",
    "shr r14d, 11",
    "jz 13f",
    "or edx, 0x800",
    "13:",
    "mov eax, 1",
    "mov rdi, r13",
    "mov rsi, rbx",
    "inc edx",
    "syscall",
    // Nobody is there to read it, and nobody tells the thread anything any more: exit(0)
    "test rax, rax",
    "js 15f",
    "test r14d, r14d",
    "jz 14f",
    "mov eax, 1",
    "mov rdi, r13",
    "mov rsi, rbx",
    "lea edx, [r14 + 1]",
    "syscall",
    "14:",
    "mfence",
    "mov r15, [r15]",
    "test r15, r15",
    "jz 2b",
    "mov eax, 1",
    "mov rdi, r15",
    "lea rsi, [rbx + 32]",
    "mov edx, 8",
    "syscall",
    "jmp 2b",
    // No order at all: how many were left when one failed last.
    "17:",
    "mov rax, rbp",
    "lea r15, [rbx + 24]",
    "jmp 16b",
    // A new thread. It takes its filters one by one, and touches its stack only after.
    "7:",
    "mov r14, [rbx + 4096]",
    "lea r15, [rbx + 4096 + 16]",
    "8:",
    "test r14, r14",
    "jz 9f",
    // seccomp(SECCOMP_SET_MODE_FILTER, 0, program)
    "mov eax, 317",
    "mov edi, 1",
    "xor esi, esi",
    "mov rdx, r15",
    "movabs r9, {marked}",
    "syscall",
    "test rax, rax",
    "jnz 10f",
    "add r15, 16",
    "dec r14",
    "jmp 8b",
    "9:",
    "mov rax, [rbx + 4096 + 8]",
    "mov rdi, rsp",
    "xor ebp, ebp",
    // As after a call, which nothing returns from.
    "push rbp",
    "jmp rax",
    // Without its filters it runs nothing: exit_group(125)
    "10:",
    "mov eax, 231",
    "mov edi, 125",
    "movabs r9, {marked}",
    "syscall",
    "ud2",
    "15:",
    "mov eax, 60",
    "xor edi, edi",
    "movabs r9, {marked}",
    "syscall",
    "ud2",
    ".size dsx_errands, . - dsx_errands",
    ".popsection",
    marked = const MARKED,
);

/// The processor's counter, as the thread reads it.
pub(super) fn counter() -> u64 {
    // SAFETY: every x86-64 processor has it, and it only reads.
    unsafe { std::arch::x86_64::_rdtsc() }
}

/// Makes a thread with `flags` that goes straight on as `dsx_errands` of `page`, `turn` and
/// `pipe`, and touches no stack. What the call returned here: its id, or an error's number negated.
///
/// # Safety
///
/// `flags` have the thread share the caller's memory, every signal is held off, and `page` stays
/// mapped for as long as the thread runs.
pub(super) unsafe fn begin(flags: u64, page: u64, turn: u32, pipe: i32) -> i64 {
    let made: i64;
    // SAFETY: the caller's contract. The new thread has the caller's stack pointer until its
    // first instructions put 0 there, and none of them uses it.
    unsafe {
        std::arch::asm!(
            "syscall",
            "test rax, rax",
            "jnz 2f",
            "mov rdi, r12",
            "mov rsi, r13",
            "mov rdx, r14",
            "jmp {errands}",
            "2:",
            errands = sym super::dsx_errands,
            inlateout("rax") libc::SYS_clone => made,
            inlateout("rdi") flags => _,
            inlateout("rsi") 0u64 => _,
            inlateout("rdx") 0u64 => _,
            in("r10") 0u64,
            in("r8") 0u64,
            in("r12") page,
            in("r13") u64::from(turn),
            in("r14") pipe as u64,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    made
}
