//! A guest program on a Linux host that runs another program in its place, which its host process
//! goes on with. The host's pages stay where they are in that process, and the kernel has to
//! place the new program around them.
//!
//! The kernel chooses where a program goes at random. These two are so long that the second one
//! would be over the host's pages wherever the kernel puts it, if it did not know of them.
//!
//! Another program has children that share its memory run a program, while its threads start more.
//!
//! It needs what `guest_linux.rs` needs, and runs as that does:
//!
//! ```text
//! DSX_TEST_KERNEL_IMAGE=<vmlinux> DSX_TEST_PROCESS_KERNEL=target/release/dsx-process-kernel \
//!     cargo test -p dsx-process --test exec_linux -- --ignored
//! ```
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

#[allow(dead_code)]
mod first_files;

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

/// What the second program writes before it ends.
const SAID: &[u8] = b"x_fr4: the second program runs\n";

/// The status the second program ends with, and the one the first ends with if the kernel
/// refuses the second.
const STATUS: u8 = 7;
const REFUSED: u8 = 8;

const TIB: u64 = 1 << 40;

/// How far the kernel moves the place of the first mapping at random: 28 bits of pages.
const RANDOM: u64 = TIB;

/// How many addresses each program takes. The kernel maps from the top down: the first program,
/// then the host's pages (less than [`RANDOM`] of them) right under it. The top of the second
/// program is at most [`RANDOM`] above or below the first one's, so from its top to its end it
/// has every address the host's pages can be at.
const FIRST: u64 = 2 * RANDOM;
const SECOND: u64 = FIRST + 3 * RANDOM;

/// The ELF number of this computer's processor, and how many addresses a program has there, where
/// ARM64 hosts have 48 bits of them.
#[cfg(target_arch = "x86_64")]
const PROCESSOR: (u16, u64) = (62, 1 << 47);
#[cfg(target_arch = "aarch64")]
const PROCESSOR: (u16, u64) = (183, 1 << 48);

/// A program that may be anywhere, of the machine code `code`, whose one segment takes `span`
/// addresses. Only its first page is ever used: the rest is past the file's end. With an
/// `interpreter`, that is the program the kernel starts in its stead.
fn elf(code: &[u8], span: u64, interpreter: Option<&str>) -> Vec<u8> {
    let name = interpreter.map(|name| [name.as_bytes(), b"\0"].concat());
    let segments = 1 + name.iter().len() as u64;
    let headers = 64 + 56 * segments;
    let entry = headers
        + name
            .as_ref()
            .map_or(0, |name| (name.len() as u64).next_multiple_of(4));
    let mut elf = Vec::new();
    elf.extend(b"\x7fELF\x02\x01\x01\0");
    elf.extend([0u8; 8]);
    elf.extend(3u16.to_le_bytes()); // ET_DYN
    elf.extend(PROCESSOR.0.to_le_bytes());
    elf.extend(1u32.to_le_bytes());
    elf.extend(entry.to_le_bytes());
    elf.extend(64u64.to_le_bytes()); // program headers
    elf.extend(0u64.to_le_bytes()); // section headers
    elf.extend(0u32.to_le_bytes());
    elf.extend(64u16.to_le_bytes());
    elf.extend(56u16.to_le_bytes());
    elf.extend((segments as u16).to_le_bytes());
    elf.extend(64u16.to_le_bytes());
    elf.extend(0u16.to_le_bytes());
    elf.extend(0u16.to_le_bytes());
    let mut segment = |kind: u32, flags: u32, at: u64, len: u64, align: u64| {
        elf.extend(kind.to_le_bytes());
        elf.extend(flags.to_le_bytes());
        // Its place in the file, its two addresses, its lengths there and in memory.
        for value in [at, at, at, len, len, align] {
            elf.extend(value.to_le_bytes());
        }
    };
    if let Some(name) = &name {
        segment(3, 4, headers, name.len() as u64, 1); // PT_INTERP, readable
    }
    segment(1, 5, 0, span, 0x1000); // PT_LOAD, readable and executable
    elf.extend(name.unwrap_or_default());
    elf.resize(entry as usize, 0);
    elf.extend(code);
    elf
}

/// Code that runs `/second` in its own place, and ends with [`REFUSED`] if it cannot.
#[cfg(target_arch = "x86_64")]
fn first() -> Vec<u8> {
    let mut code = vec![0x31, 0xd2, 0x52]; // xor edx, edx; push rdx
    let rest = [
        &[0x57, 0x48, 0x89, 0xe6][..],        // push rdi; mov rsi, rsp
        &[0xb8, 59, 0, 0, 0, 0x0f, 0x05][..], // execve(rdi, rsi, rdx)
        &end_with(REFUSED)[..],
    ]
    .concat();
    // lea rdi, [rip + to the name], which follows the code
    code.extend([0x48, 0x8d, 0x3d]);
    code.extend((rest.len() as u32).to_le_bytes());
    code.extend(rest);
    code.extend(b"/second\0");
    code
}

/// Code that writes [`SAID`] to its output and ends with [`STATUS`].
#[cfg(target_arch = "x86_64")]
fn second() -> Vec<u8> {
    let mut code = vec![0xb8, 1, 0, 0, 0, 0xbf, 1, 0, 0, 0]; // write(1, said, length)
    let mut rest = vec![0xba];
    rest.extend((SAID.len() as u32).to_le_bytes());
    rest.extend([0x0f, 0x05]);
    rest.extend(end_with(STATUS));
    // lea rsi, [rip + to the words], which follow the code
    code.extend([0x48, 0x8d, 0x35]);
    code.extend((rest.len() as u32).to_le_bytes());
    code.extend(rest);
    code.extend(SAID);
    code
}

/// exit_group(status)
#[cfg(target_arch = "x86_64")]
fn end_with(status: u8) -> [u8; 12] {
    [0xb8, 231, 0, 0, 0, 0xbf, status, 0, 0, 0, 0x0f, 0x05]
}

/// `movz x<register>, #<value>`
#[cfg(target_arch = "aarch64")]
fn put(register: u32, value: u32) -> u32 {
    0xd280_0000 | value << 5 | register
}

#[cfg(target_arch = "aarch64")]
const SVC: u32 = 0xd400_0001;

/// The code `words`, and what follows it.
#[cfg(target_arch = "aarch64")]
fn with(words: &[u32], after: &[u8]) -> Vec<u8> {
    let mut code: Vec<u8> = words.iter().flat_map(|it| it.to_le_bytes()).collect();
    code.extend(after);
    code
}

/// As above, for ARM64.
#[cfg(target_arch = "aarch64")]
fn first() -> Vec<u8> {
    let words = [
        // The arguments, on the stack: sub sp, sp, #16; adr x0, the name; stp x0, xzr, [sp]
        0xd100_43ff,
        0x1000_0000 | 9 << 5,
        0xa900_7fe0,
        // execve(x0, sp, 0)
        0x9100_03e1,
        put(2, 0),
        put(8, 221),
        SVC,
        // exit_group(REFUSED)
        put(0, REFUSED.into()),
        put(8, 94),
        SVC,
    ];
    with(&words, b"/second\0")
}

/// As above, for ARM64.
#[cfg(target_arch = "aarch64")]
fn second() -> Vec<u8> {
    let words = [
        // write(1, said, length), with `adr x1` of the words behind the code
        put(0, 1),
        0x1000_0001 | 7 << 5,
        put(2, SAID.len() as u32),
        put(8, 64),
        SVC,
        // exit_group(STATUS)
        put(0, STATUS.into()),
        put(8, 94),
        SVC,
    ];
    with(&words, SAID)
}

#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn x_fr4_a_program_runs_in_place_of_another_wherever_the_kernel_puts_it() {
    run(
        "exec-linux",
        &[
            ("init", &elf(&first(), FIRST, None)),
            ("second", &elf(&second(), SECOND, None)),
        ],
    );
}

/// The kernel puts a program that names an interpreter from two thirds of the addresses on, and
/// takes no other place by itself. The first program is so long that the host's pages, right under
/// it, begin 2 to 4 times [`RANDOM`] above that, as they may be where a host gives a process few
/// addresses, and the second would be over them wherever it began.
#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn x_fr4_a_program_with_an_interpreter_runs_where_the_hosts_pages_are_not() {
    let first_takes = (PROCESSOR.1 / 3 - 4 * RANDOM) / 0x1000 * 0x1000;
    run(
        "exec-linux-interpreter",
        &[
            ("init", &elf(&first(), first_takes, None)),
            ("second", &elf(&[], 6 * RANDOM, Some("/interpreter"))),
            ("interpreter", &elf(&second(), 0x1000, None)),
        ],
    );
}

/// How often a program is run beside threads that start, and how many threads start each time.
const TURNS: u32 = 400;
const THREADS: u32 = 24;

/// The bytes the threads share, each stack there, and where the first begins. Before the stacks are
/// the words they wait on: the turn, the last turn whose program ended, the last whose threads
/// ended, that program's status, and from 64 on each thread's number until it ended.
const SHARED: u32 = 0x8_0000;
const STACK: u32 = 0x4000;
const STACKS: u32 = 0x1_0000;

/// CLONE_VM, CLONE_FS, CLONE_FILES, CLONE_SIGHAND, CLONE_THREAD and CLONE_SYSVSEM.
const THREAD: u32 = 0x5_0f00;
/// The same with CLONE_PARENT_SETTID and CLONE_CHILD_CLEARTID.
const NUMBERED: u32 = THREAD | 0x30_0000;
/// CLONE_VM, CLONE_VFORK and SIGCHLD.
const VFORK: u32 = 0x4111;

// Each turn the first thread has a child made as by vfork run `/second`, and waits until it ended.
// Meanwhile a second thread starts as many threads as a turn has, which wait until then too.
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".pushsection .rodata.threads_program, \"a\", @progbits",
    ".balign 16",
    ".globl threads_program",
    ".globl threads_program_end",
    "threads_program:",
    // mmap(0, SHARED, read and write, private and anonymous, -1, 0)
    "xor edi, edi",
    "mov esi, {shared}",
    "mov edx, 3",
    "mov r10d, 0x22",
    "mov r8, -1",
    "xor r9d, r9d",
    "mov eax, 9",
    "syscall",
    "mov rbx, rax",
    // The thread that starts the others.
    "mov edi, {thread}",
    "lea rsi, [rbx + {starter_stack}]",
    "xor edx, edx",
    "xor r10d, r10d",
    "xor r8d, r8d",
    "mov eax, 56",
    "syscall",
    "test eax, eax",
    "js .Lthreads_wrong",
    "jz .Lthreads_starter",
    "xor ebp, ebp",
    ".Lthreads_turn:",
    "inc ebp",
    "mov dword ptr [rbx], ebp",
    "mov rdi, rbx",
    "call .Lthreads_wake",
    "mov edi, {vfork}",
    "lea rsi, [rbx + {child_stack}]",
    "xor edx, edx",
    "xor r10d, r10d",
    "xor r8d, r8d",
    "mov eax, 56",
    "syscall",
    "test eax, eax",
    "js .Lthreads_wrong",
    "jz .Lthreads_child",
    // wait4(the child, its status, 0, 0)
    "mov edi, eax",
    "lea rsi, [rbx + 12]",
    "xor edx, edx",
    "xor r10d, r10d",
    "mov eax, 61",
    "syscall",
    "test eax, eax",
    "js .Lthreads_wrong",
    "cmp dword ptr [rbx + 12], 0",
    "jne .Lthreads_wrong",
    "mov dword ptr [rbx + 4], ebp",
    "lea rdi, [rbx + 4]",
    "call .Lthreads_wake",
    "lea rdi, [rbx + 8]",
    "call .Lthreads_until",
    "cmp ebp, {turns}",
    "jne .Lthreads_turn",
    // write(1, said, length)
    "mov edi, 1",
    "lea rsi, [rip + .Lthreads_said]",
    "mov edx, {said}",
    "mov eax, 1",
    "syscall",
    "mov edi, {status}",
    "jmp .Lthreads_end",
    ".Lthreads_wrong:",
    "mov edi, {refused}",
    ".Lthreads_end:",
    "mov eax, 231",
    "syscall",
    // execve("/second", its name alone, 0), on the child's own stack
    ".Lthreads_child:",
    "xor edx, edx",
    "push rdx",
    "lea rdi, [rip + .Lthreads_second]",
    "push rdi",
    "mov rsi, rsp",
    "mov eax, 59",
    "syscall",
    "jmp .Lthreads_wrong",
    ".Lthreads_starter:",
    "xor ebp, ebp",
    ".Lthreads_next:",
    "inc ebp",
    "mov rdi, rbx",
    "call .Lthreads_until",
    "xor r12d, r12d",
    ".Lthreads_start:",
    "mov eax, r12d",
    "inc eax",
    "imul eax, eax, {stack}",
    "lea rsi, [rbx + rax + {stacks}]",
    "lea rdx, [rbx + r12 * 4 + 64]",
    "mov r10, rdx",
    "xor r8d, r8d",
    "mov edi, {numbered}",
    "mov eax, 56",
    "syscall",
    "test eax, eax",
    "js .Lthreads_wrong",
    "jz .Lthreads_waiter",
    "inc r12d",
    "cmp r12d, {threads}",
    "jne .Lthreads_start",
    "xor r12d, r12d",
    // futex(its number, FUTEX_WAIT, the number, 0) until the kernel cleared it
    ".Lthreads_join:",
    "lea rdi, [rbx + r12 * 4 + 64]",
    "mov edx, dword ptr [rdi]",
    "test edx, edx",
    "jz .Lthreads_joined",
    "xor esi, esi",
    "xor r10d, r10d",
    "mov eax, 202",
    "syscall",
    "jmp .Lthreads_join",
    ".Lthreads_joined:",
    "inc r12d",
    "cmp r12d, {threads}",
    "jne .Lthreads_join",
    "mov dword ptr [rbx + 8], ebp",
    "lea rdi, [rbx + 8]",
    "call .Lthreads_wake",
    "jmp .Lthreads_next",
    ".Lthreads_waiter:",
    "lea rdi, [rbx + 4]",
    "call .Lthreads_until",
    "xor edi, edi",
    "mov eax, 60",
    "syscall",
    // futex(rdi, FUTEX_WAIT_PRIVATE, what is there, 0) until the turn is there
    ".Lthreads_until:",
    "mov edx, dword ptr [rdi]",
    "cmp edx, ebp",
    "je .Lthreads_there",
    "mov esi, 128",
    "xor r10d, r10d",
    "mov eax, 202",
    "syscall",
    "jmp .Lthreads_until",
    ".Lthreads_there:",
    "ret",
    // futex(rdi, FUTEX_WAKE_PRIVATE, all)
    ".Lthreads_wake:",
    "mov esi, 129",
    "mov edx, 0x7fffffff",
    "mov eax, 202",
    "syscall",
    "ret",
    ".Lthreads_second:",
    ".asciz \"/second\"",
    ".Lthreads_said:",
    ".ascii \"x_fr4: the second program runs\\n\"",
    "threads_program_end:",
    ".popsection",
    shared = const SHARED,
    thread = const THREAD,
    numbered = const NUMBERED,
    vfork = const VFORK,
    stack = const STACK,
    stacks = const STACKS,
    starter_stack = const STACKS + (THREADS + 1) * STACK,
    child_stack = const STACKS + (THREADS + 2) * STACK,
    turns = const TURNS,
    threads = const THREADS,
    said = const SAID.len(),
    status = const STATUS,
    refused = const REFUSED,
);

// As above, for ARM64.
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".pushsection .rodata.threads_program, \"a\", @progbits",
    ".balign 16",
    ".globl threads_program",
    ".globl threads_program_end",
    "threads_program:",
    // mmap(0, SHARED, read and write, private and anonymous, -1, 0)
    "mov x0, #0",
    "movz x1, #({shared} >> 16), lsl #16",
    "mov x2, #3",
    "mov x3, #0x22",
    "mov x4, #-1",
    "mov x5, #0",
    "mov x8, #222",
    "svc #0",
    "mov x19, x0",
    // The first stack, which others follow.
    "movz x22, #({stacks} >> 16), lsl #16",
    "add x22, x19, x22",
    "mov x23, #{stack}",
    // The thread that starts the others.
    "movz w0, #({thread} & 0xffff)",
    "movk w0, #({thread} >> 16), lsl #16",
    "mov x1, #({threads} + 1)",
    "madd x1, x1, x23, x22",
    "mov x2, #0",
    "mov x3, #0",
    "mov x4, #0",
    "mov x8, #220",
    "svc #0",
    "tbnz w0, #31, .Lthreads_wrong",
    "cbz w0, .Lthreads_starter",
    "mov w20, #0",
    ".Lthreads_turn:",
    "add w20, w20, #1",
    "stlr w20, [x19]",
    "mov x0, x19",
    "bl .Lthreads_wake",
    "mov w0, #{vfork}",
    "mov x1, #({threads} + 2)",
    "madd x1, x1, x23, x22",
    "mov x2, #0",
    "mov x3, #0",
    "mov x4, #0",
    "mov x8, #220",
    "svc #0",
    "tbnz w0, #31, .Lthreads_wrong",
    "cbz w0, .Lthreads_child",
    // wait4(the child, its status, 0, 0)
    "add x1, x19, #12",
    "mov x2, #0",
    "mov x3, #0",
    "mov x8, #260",
    "svc #0",
    "tbnz w0, #31, .Lthreads_wrong",
    "ldr w0, [x19, #12]",
    "cbnz w0, .Lthreads_wrong",
    "add x0, x19, #4",
    "stlr w20, [x0]",
    "bl .Lthreads_wake",
    "add x0, x19, #8",
    "bl .Lthreads_until",
    "cmp w20, #{turns}",
    "b.ne .Lthreads_turn",
    // write(1, said, length)
    "mov x0, #1",
    "adr x1, .Lthreads_said",
    "mov x2, #{said}",
    "mov x8, #64",
    "svc #0",
    "mov x0, #{status}",
    "b .Lthreads_end",
    ".Lthreads_wrong:",
    "mov x0, #{refused}",
    ".Lthreads_end:",
    "mov x8, #94",
    "svc #0",
    // execve("/second", its name alone, 0), on the child's own stack
    ".Lthreads_child:",
    "adr x0, .Lthreads_second",
    "stp x0, xzr, [sp, #-16]!",
    "mov x1, sp",
    "mov x2, #0",
    "mov x8, #221",
    "svc #0",
    "b .Lthreads_wrong",
    ".Lthreads_starter:",
    "mov w20, #0",
    ".Lthreads_next:",
    "add w20, w20, #1",
    "mov x0, x19",
    "bl .Lthreads_until",
    "mov x21, #0",
    ".Lthreads_start:",
    "movz w0, #({numbered} & 0xffff)",
    "movk w0, #({numbered} >> 16), lsl #16",
    "add x1, x21, #1",
    "madd x1, x1, x23, x22",
    "add x2, x19, #64",
    "add x2, x2, x21, lsl #2",
    "mov x3, #0",
    "mov x4, x2",
    "mov x8, #220",
    "svc #0",
    "tbnz w0, #31, .Lthreads_wrong",
    "cbz w0, .Lthreads_waiter",
    "add x21, x21, #1",
    "cmp x21, #{threads}",
    "b.ne .Lthreads_start",
    "mov x21, #0",
    // futex(its number, FUTEX_WAIT, the number, 0) until the kernel cleared it
    ".Lthreads_join:",
    "add x0, x19, #64",
    "add x0, x0, x21, lsl #2",
    "ldar w2, [x0]",
    "cbz w2, .Lthreads_joined",
    "mov x1, #0",
    "mov x3, #0",
    "mov x8, #98",
    "svc #0",
    "b .Lthreads_join",
    ".Lthreads_joined:",
    "add x21, x21, #1",
    "cmp x21, #{threads}",
    "b.ne .Lthreads_join",
    "add x0, x19, #8",
    "stlr w20, [x0]",
    "bl .Lthreads_wake",
    "b .Lthreads_next",
    ".Lthreads_waiter:",
    "add x0, x19, #4",
    "bl .Lthreads_until",
    "mov x0, #0",
    "mov x8, #93",
    "svc #0",
    // futex(x0, FUTEX_WAIT_PRIVATE, what is there, 0) until the turn is there
    ".Lthreads_until:",
    "mov x9, x0",
    ".Lthreads_look:",
    "ldar w2, [x9]",
    "cmp w2, w20",
    "b.eq .Lthreads_there",
    "mov x0, x9",
    "mov x1, #128",
    "mov x3, #0",
    "mov x8, #98",
    "svc #0",
    "b .Lthreads_look",
    ".Lthreads_there:",
    "ret",
    // futex(x0, FUTEX_WAKE_PRIVATE, all)
    ".Lthreads_wake:",
    "mov x1, #129",
    "mov w2, #0x7fffffff",
    "mov x8, #98",
    "svc #0",
    "ret",
    ".Lthreads_second:",
    ".asciz \"/second\"",
    ".Lthreads_said:",
    ".ascii \"x_fr4: the second program runs\\n\"",
    "threads_program_end:",
    ".popsection",
    shared = const SHARED,
    thread = const THREAD,
    numbered = const NUMBERED,
    vfork = const VFORK,
    stack = const STACK,
    stacks = const STACKS,
    turns = const TURNS,
    threads = const THREADS,
    said = const SAID.len(),
    status = const STATUS,
    refused = const REFUSED,
);

extern "C" {
    static threads_program: u8;
    static threads_program_end: u8;
}

/// The code above, which runs wherever it is.
fn threads() -> &'static [u8] {
    let from = std::ptr::addr_of!(threads_program);
    let to = std::ptr::addr_of!(threads_program_end);
    // SAFETY: the two are the ends of one run of bytes of this program's, which nothing writes.
    unsafe { std::slice::from_raw_parts(from, to as usize - from as usize) }
}

/// Code that ends at once, with status 0.
#[cfg(target_arch = "x86_64")]
fn nothing() -> Vec<u8> {
    end_with(0).to_vec()
}

/// As above, for ARM64.
#[cfg(target_arch = "aarch64")]
fn nothing() -> Vec<u8> {
    with(&[put(0, 0), put(8, 94), SVC], &[])
}

/// A child made as by vfork runs its program from its maker's memory, which the maker's other threads
/// go on in meanwhile, and start more threads. None of those may have the pages of the child's
/// host thread before that one is gone from them: the host waited for the new thread to end, or had
/// its stack where the old one still ran. The program is run often, as it is chance what
/// overlaps.
#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn x_fr4_threads_start_while_a_child_that_shares_their_memory_runs_another_program() {
    run(
        "exec-linux-threads",
        &[
            ("init", &elf(threads(), 0x1000, None)),
            ("second", &elf(&nothing(), 0x1000, None)),
        ],
    );
}

/// Runs the kernel with `programs`, the first of them `/init`, and looks for [`SAID`] and
/// [`STATUS`].
fn run(name: &str, programs: &[(&str, &[u8])]) {
    let image = std::env::var_os("DSX_TEST_KERNEL_IMAGE").expect("DSX_TEST_KERNEL_IMAGE");
    let kernel = std::env::var_os("DSX_TEST_PROCESS_KERNEL").expect("DSX_TEST_PROCESS_KERNEL");
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let files = folder.join("first.cpio");
    std::fs::write(&files, first_files::with_programs(programs)).unwrap();

    let mut run = Command::new(kernel)
        .env(dsx_process::stand_where::ASKED, "1")
        .arg("--first-files")
        .arg(&files)
        .arg(image)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the kernel's process did not start");
    let pid = run.id() as libc::pid_t;
    let (mut out, mut errors) = (run.stdout.take().unwrap(), run.stderr.take().unwrap());
    let (send, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = out.read_to_end(&mut said);
        let mut told = Vec::new();
        let _ = errors.read_to_end(&mut told);
        let _ = send.send((said, told, run.wait()));
    });
    let (said, told, status) = ended
        .recv_timeout(Duration::from_secs(120))
        .unwrap_or_else(|_| {
            // It says where each of its threads and channels stands, which takes it no time.
            // SAFETY: plain values; the process is this test's child, not waited for yet.
            unsafe { libc::kill(pid, libc::SIGUSR2) };
            let by_itself = ended.recv_timeout(Duration::from_secs(5));
            by_itself.unwrap_or_else(|_| {
                // SAFETY: as above.
                unsafe { libc::kill(pid, libc::SIGKILL) };
                ended.recv().unwrap()
            })
        });
    let said = String::from_utf8_lossy(&said);
    let told = String::from_utf8_lossy(&told);
    println!("{said}\n{told}\nthe kernel's process ended: {status:?}");
    assert!(
        !told.contains("hosted: a processor stands still:"),
        "a processor of the kernel stood still"
    );
    assert!(
        said.contains(std::str::from_utf8(SAID).unwrap().trim_end()),
        "the programs did not get to their end"
    );
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "the last program did not end with its status"
    );
}
