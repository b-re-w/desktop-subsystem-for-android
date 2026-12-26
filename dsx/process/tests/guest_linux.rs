//! A guest program on a Linux host: the kernel's process enters a kernel image, the kernel runs
//! the program as its first, and the program runs in a host process of its own, whose calls
//! reach the kernel.
//!
//! It needs a kernel image and the kernel's program with a static host process beside it, which
//! the test of the core's kernel builds, so it runs only when asked for:
//!
//! ```text
//! cargo build --release -p dsx-process --bin dsx-process-kernel
//! cargo rustc --release -p dsx-process --bin dsx-process-host -- -C target-feature=+crt-static
//! DSX_TEST_KERNEL_IMAGE=<vmlinux> DSX_TEST_PROCESS_KERNEL=target/release/dsx-process-kernel \
//!     cargo test -p dsx-process --test guest_linux -- --ignored
//! ```
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

mod first_files;

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// What the program writes before it ends.
const SAID: &[u8] = b"fr49: a guest program runs on a Linux host\n";

/// The status the program ends with, which the kernel reports when its first program ends.
const STATUS: u8 = 7;

/// Where the program is loaded in the guest.
const BASE: u64 = 0x40_0000;

/// The statuses it ends with instead: it could not register itself for barriers, and the process
/// it made could not have one.
const NOT_REGISTERED: u8 = 8;
const NO_BARRIER: u8 = 9;

/// membarrier()'s commands: a barrier on every processor that runs the process, and what a
/// process registers itself with first.
const PRIVATE_EXPEDITED: u8 = 1 << 3;
const REGISTER_PRIVATE_EXPEDITED: u8 = 1 << 4;

/// The ELF number of this computer's processor.
#[cfg(target_arch = "x86_64")]
const MACHINE: u16 = 62;
#[cfg(target_arch = "aarch64")]
const MACHINE: u16 = 183;

/// Code that waits, starts a thread that ends at once, waits again, registers itself for barriers,
/// makes a process that has one, waits for it, writes the words behind it, [`SAID`], and ends with
/// [`STATUS`]. The kernel asks the host process's first thread for the new one after that had
/// nothing to do for a while. As the process is made, the kernel says anew what its maker has at
/// every address. The new process never registers itself: its maker did, and that is enough on
/// Linux.
#[cfg(target_arch = "x86_64")]
fn code() -> Vec<u8> {
    let mut code = Vec::new();
    // A tenth of a second, on the stack: sub rsp, 16; mov qword [rsp], 0; mov qword [rsp + 8], ns
    code.extend([0x48, 0x83, 0xec, 0x10]);
    code.extend([0x48, 0xc7, 0x04, 0x24, 0, 0, 0, 0]);
    code.extend([0x48, 0xc7, 0x44, 0x24, 0x08]);
    code.extend(100_000_000u32.to_le_bytes());
    // nanosleep(rsp, 0)
    let wait = [0xb8, 35, 0, 0, 0, 0x48, 0x89, 0xe7, 0x31, 0xf6, 0x0f, 0x05];
    code.extend(wait);
    // clone(CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD, 0, 0, 0, 0): the
    // thread has its maker's stack pointer and uses no stack.
    code.extend([0xb8, 56, 0, 0, 0, 0xbf]);
    code.extend(0x1_0f00u32.to_le_bytes());
    code.extend([0x31, 0xf6, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x45, 0x31, 0xc0]);
    code.extend([0x0f, 0x05]);
    // The new thread, which finds 0: exit(0). Its maker goes on past it.
    code.extend([0x85, 0xc0, 0x75, 9]);
    code.extend([0xb8, 60, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05]);
    code.extend(wait);
    // membarrier(command, 0, 0)
    let barrier = |command: u8| {
        let mut call = vec![0xb8, 68, 1, 0, 0, 0xbf, command, 0, 0, 0];
        call.extend([0x31, 0xf6, 0x31, 0xd2, 0x0f, 0x05]);
        call
    };
    // exit_group(status), unless the test before it found 0
    let end_with = |status: u8| {
        let mut call = vec![0x74, 12, 0xb8, 231, 0, 0, 0];
        call.extend([0xbf, status, 0, 0, 0, 0x0f, 0x05]);
        call
    };
    code.extend(barrier(REGISTER_PRIVATE_EXPEDITED));
    code.extend([0x85, 0xc0]); // test eax, eax
    code.extend(end_with(NOT_REGISTERED));
    // fork(). The new process, which finds 0, ends with what its barrier returned: mov edi, eax;
    // exit(edi). Its maker goes on past it.
    let mut child = barrier(PRIVATE_EXPEDITED);
    child.extend([0x89, 0xc7, 0xb8, 60, 0, 0, 0, 0x0f, 0x05]);
    code.extend([0xb8, 57, 0, 0, 0, 0x0f, 0x05, 0x85, 0xc0]);
    code.extend([0x75, child.len() as u8]);
    code.extend(child);
    // wait4(-1, rsp, 0, 0)
    code.extend([0xb8, 61, 0, 0, 0, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff]);
    code.extend([0x48, 0x89, 0xe6, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x0f, 0x05]);
    code.extend([0x83, 0x3c, 0x24, 0]); // cmp dword [rsp], 0
    code.extend(end_with(NO_BARRIER));
    // write(1, said, length)
    code.extend([0xb8, 1, 0, 0, 0]);
    code.extend([0xbf, 1, 0, 0, 0]);
    // lea rsi, [rip + to the words], which follow the code
    code.extend([0x48, 0x8d, 0x35]);
    let lea_end = code.len() + 4;
    let code_len = lea_end + 5 + 2 + 5 + 5 + 2;
    code.extend(((code_len - lea_end) as u32).to_le_bytes());
    code.push(0xba);
    code.extend((SAID.len() as u32).to_le_bytes());
    code.extend([0x0f, 0x05]);
    // exit_group(STATUS)
    code.extend([0xb8, 231, 0, 0, 0]);
    code.extend([0xbf, STATUS, 0, 0, 0]);
    code.extend([0x0f, 0x05]);
    assert_eq!(code.len(), code_len);
    code
}

/// As above, for ARM64.
#[cfg(target_arch = "aarch64")]
fn code() -> Vec<u8> {
    /// `movz x<register>, #<value>`
    fn put(register: u32, value: u32) -> u32 {
        0xd280_0000 | value << 5 | register
    }
    /// `movk x<register>, #<value>, lsl #16`
    fn put_high(register: u32, value: u32) -> u32 {
        0xf2a0_0000 | value << 5 | register
    }
    const SVC: u32 = 0xd400_0001;
    const WAIT: u32 = 100_000_000;
    // mov x0, sp; nanosleep(x0, 0)
    let wait = [0x9100_03e0, put(1, 0), put(8, 101), SVC];
    let mut code = vec![
        // A tenth of a second, on the stack: sub sp, sp, #16; stp xzr, x9, [sp]
        0xd100_43ff,
        put(9, WAIT & 0xffff),
        put_high(9, WAIT >> 16),
        0xa900_27ff,
    ];
    code.extend(wait);
    code.extend([
        // clone(CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD, 0, 0, 0, 0): the
        // thread has its maker's stack pointer and uses no stack.
        put(0, 0x0f00),
        put_high(0, 1),
        put(1, 0),
        put(2, 0),
        put(3, 0),
        put(4, 0),
        put(8, 220),
        SVC,
        // The new thread, which finds 0: exit(0). Its maker goes on past it: cbnz x0
        0xb500_0000 | 4 << 5,
        put(0, 0),
        put(8, 93),
        SVC,
    ]);
    code.extend(wait);
    code.extend([
        // membarrier(REGISTER_PRIVATE_EXPEDITED, 0, 0)
        put(0, REGISTER_PRIVATE_EXPEDITED.into()),
        put(1, 0),
        put(2, 0),
        put(8, 283),
        SVC,
        // exit_group(NOT_REGISTERED), unless it returned 0: cbz x0
        0xb400_0000 | 4 << 5,
        put(0, NOT_REGISTERED.into()),
        put(8, 94),
        SVC,
        // clone(SIGCHLD, 0, 0, 0, 0): a new process, as fork() makes it.
        put(0, 17),
        put(1, 0),
        put(2, 0),
        put(3, 0),
        put(4, 0),
        put(8, 220),
        SVC,
        // The new process, which finds 0, ends with what its barrier returned. Its maker goes on
        // past it: cbnz x0
        0xb500_0000 | 8 << 5,
        put(0, PRIVATE_EXPEDITED.into()),
        put(1, 0),
        put(2, 0),
        put(8, 283),
        SVC,
        put(8, 93),
        SVC,
        // wait4(-1, sp, 0, 0): movn x0, #0; mov x1, sp
        0x9280_0000,
        0x9100_03e1,
        put(2, 0),
        put(3, 0),
        put(8, 260),
        SVC,
        // exit_group(NO_BARRIER), unless the status is 0: ldr w9, [sp]; cbz w9
        0xb940_03e9,
        0x3400_0009 | 4 << 5,
        put(0, NO_BARRIER.into()),
        put(8, 94),
        SVC,
        // write(1, said, length), with `adr x1` of the words behind the eight instructions
        put(0, 1),
        0x1000_0001 | 7 << 5,
        put(2, SAID.len() as u32),
        put(8, 64),
        SVC,
        // exit_group(STATUS)
        put(0, STATUS.into()),
        put(8, 94),
        SVC,
    ]);
    code.iter().flat_map(|it| it.to_le_bytes()).collect()
}

/// The length of a program's headers, which its code and its words follow.
const HEADERS: u64 = 64 + 56;

/// A static program of [`code`].
fn program() -> Vec<u8> {
    let mut code = code();
    code.extend(SAID);
    elf(&code, 0)
}

/// A static program of `code`, which begins at its byte `entry`.
fn elf(code: &[u8], entry: u64) -> Vec<u8> {
    let total = HEADERS + code.len() as u64;

    let mut elf = Vec::new();
    elf.extend(b"\x7fELF\x02\x01\x01\0");
    elf.extend([0u8; 8]);
    elf.extend(2u16.to_le_bytes()); // ET_EXEC
    elf.extend(MACHINE.to_le_bytes());
    elf.extend(1u32.to_le_bytes());
    elf.extend((BASE + HEADERS + entry).to_le_bytes()); // entry
    elf.extend(64u64.to_le_bytes()); // program headers
    elf.extend(0u64.to_le_bytes()); // section headers
    elf.extend(0u32.to_le_bytes());
    elf.extend(64u16.to_le_bytes());
    elf.extend(56u16.to_le_bytes());
    elf.extend(1u16.to_le_bytes());
    elf.extend(64u16.to_le_bytes());
    elf.extend(0u16.to_le_bytes());
    elf.extend(0u16.to_le_bytes());
    // PT_LOAD, readable and executable, the whole file
    elf.extend(1u32.to_le_bytes());
    elf.extend(5u32.to_le_bytes());
    elf.extend(0u64.to_le_bytes());
    elf.extend(BASE.to_le_bytes());
    elf.extend(BASE.to_le_bytes());
    elf.extend(total.to_le_bytes());
    elf.extend(total.to_le_bytes());
    elf.extend(0x1000u64.to_le_bytes());
    assert_eq!(elf.len() as u64, HEADERS);
    elf.extend(code);
    elf
}

#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn fr49_a_guest_program_runs_in_its_own_host_process_on_linux() {
    let said = run("guest-linux", &program());
    assert!(
        said.contains("Run /init as init process"),
        "the kernel did not start its first program"
    );
    assert!(
        said.contains(std::str::from_utf8(SAID).unwrap().trim_end()),
        "the program's line did not come out of the kernel's console"
    );
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "the program did not end with its status"
    );
}

// A program that reads the time through the vDSO the kernel gave it. It ends with status 7 when
// what the vDSO says is always between what two system calls say, and reading the time there
// took less than the calls, and with another one when not. It refers to nothing by address, and
// keeps what it needs on its stack.
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".pushsection .rodata.reads_the_time,\"a\",@progbits",
    ".globl reads_the_time",
    ".globl reads_the_time_end",
    "reads_the_time:",
    // The vDSO's header is where the auxiliary vector says (33), after the environment.
    "mov rcx, [rsp]",
    "lea rsi, [rsp + rcx * 8 + 16]",
    "2: lodsq",
    "test rax, rax",
    "jnz 2b",
    "mov edi, 2",
    "3: lodsq",
    "mov rdx, rax",
    "lodsq",
    "test rdx, rdx",
    "jz 90f",
    "cmp rdx, 33",
    "jne 3b",
    "mov rbx, rax",
    // Its dynamic table (2), and there its table of symbols (4, 5, 6).
    "mov rsi, [rbx + 32]",
    "add rsi, rbx",
    "4: cmp dword ptr [rsi], 2",
    "je 5f",
    "add rsi, 56",
    "jmp 4b",
    "5: mov rsi, [rsi + 16]",
    "add rsi, rbx",
    "6: lodsq",
    "mov rdx, rax",
    "lodsq",
    "add rax, rbx",
    "cmp rdx, 4",
    "cmove r8, rax",
    "cmp rdx, 5",
    "cmove r9, rax",
    "cmp rdx, 6",
    "cmove r10, rax",
    "test rdx, rdx",
    "jnz 6b",
    "mov r8d, [r8 + 4]",
    "7: mov edi, 3",
    "test r8d, r8d",
    "jz 90f",
    "mov edi, [r10]",
    "add rdi, r9",
    "lea rsi, [rip + 95f]",
    "mov ecx, 21",
    "repe cmpsb",
    "je 8f",
    "add r10, 24",
    "dec r8d",
    "jmp 7b",
    "8: add rbx, [r10 + 8]",
    // r12 to r14: the times of a call, the vDSO and another call; r15: rounds.
    "and rsp, -16",
    "sub rsp, 32",
    "mov r15d, 10000",
    "9: call 80f",
    "mov r12, rax",
    "call 70f",
    "mov r13, rax",
    "call 80f",
    "mov edi, 4",
    "cmp r13, r12",
    "jb 90f",
    "cmp rax, r13",
    "jb 90f",
    "dec r15d",
    "jnz 9b",
    // How long ten thousand of each take.
    "call 80f",
    "mov r12, rax",
    "mov r15d, 10000",
    "22: call 80f",
    "dec r15d",
    "jnz 22b",
    "mov r13, rax",
    "mov r15d, 10000",
    "23: call 70f",
    "dec r15d",
    "jnz 23b",
    "sub rax, r13",
    "sub r13, r12",
    "mov edi, 5",
    "cmp rax, r13",
    "jae 90f",
    "mov edi, 7",
    // exit_group
    "90: mov eax, 231",
    "syscall",
    "ud2",
    // The monotonic time by the vDSO, in nanoseconds: all ones when it failed.
    "70: sub rsp, 24",
    "mov edi, 1",
    "mov rsi, rsp",
    "call rbx",
    "jmp 81f",
    // The same by a system call, clock_gettime.
    "80: sub rsp, 24",
    "mov eax, 228",
    "mov edi, 1",
    "mov rsi, rsp",
    "syscall",
    "81: test eax, eax",
    "jnz 82f",
    "imul rax, qword ptr [rsp], 1000000000",
    "add rax, [rsp + 8]",
    "add rsp, 24",
    "ret",
    "82: mov edi, 6",
    "jmp 90b",
    "95: .asciz \"__vdso_clock_gettime\"",
    "reads_the_time_end:",
    ".popsection",
);

#[cfg(target_arch = "x86_64")]
extern "C" {
    static reads_the_time: u8;
    static reads_the_time_end: u8;
}

// A program that prints the last lines of the boot before, the console's and then the programs', and
// writes ten thousand lines of its own to pmsg0. It makes that device itself, by the number the
// kernel says in /sys, as Android's init does: not every kernel has a file system that makes them.
// It ends with status 7, and with another one when a call failed: 2 and 3 are the mounts, 4 and 5
// the last lines, 6 and 8 opening and writing the device, 9 and 10 its number and making it.
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".pushsection .rodata.keeps_lines,\"a\",@progbits",
    ".globl keeps_lines",
    ".globl keeps_lines_end",
    "keeps_lines:",
    "sub rsp, 4096",
    // mkdir, and mount the two file systems.
    "lea rdi, [rip + 90f]",
    "mov esi, 493",
    "mov eax, 83",
    "syscall",
    "lea rdi, [rip + 92f]",
    "mov esi, 493",
    "mov eax, 83",
    "syscall",
    "mov r12d, 2",
    "lea rsi, [rip + 90f]",
    "lea rdx, [rip + 91f]",
    "call 60f",
    "mov r12d, 3",
    "lea rsi, [rip + 92f]",
    "lea rdx, [rip + 93f]",
    "call 60f",
    "mov r12d, 4",
    "lea rdi, [rip + 94f]",
    "call 50f",
    "mov r12d, 5",
    "lea rdi, [rip + 95f]",
    "call 50f",
    // Reads the device's number, "<major>:0", into edx.
    "mov r12d, 9",
    "lea rdi, [rip + 98f]",
    "xor esi, esi",
    "mov eax, 2",
    "syscall",
    "test eax, eax",
    "js 70f",
    "mov edi, eax",
    "mov rsi, rsp",
    "mov edx, 16",
    "xor eax, eax",
    "syscall",
    "test rax, rax",
    "jle 70f",
    "xor edx, edx",
    "mov rsi, rsp",
    "3: movzx eax, byte ptr [rsi]",
    "inc rsi",
    "sub eax, 48",
    "cmp eax, 9",
    "ja 4f",
    "imul edx, edx, 10",
    "add edx, eax",
    "jmp 3b",
    // mknod(/pmsg0, S_IFCHR | 0600, major << 8)
    "4: shl edx, 8",
    "mov r12d, 10",
    "lea rdi, [rip + 96f]",
    "mov esi, 0x2180",
    "mov eax, 133",
    "syscall",
    "test eax, eax",
    "jnz 70f",
    // open(/pmsg0, O_WRONLY)
    "mov r12d, 6",
    "lea rdi, [rip + 96f]",
    "mov esi, 1",
    "mov eax, 2",
    "syscall",
    "test eax, eax",
    "js 70f",
    "mov ebx, eax",
    "mov r12d, 8",
    "mov r13d, 10000",
    "2: mov edi, ebx",
    "lea rsi, [rip + 97f]",
    "mov edx, 7",
    "mov eax, 1",
    "syscall",
    "cmp rax, 7",
    "jne 70f",
    "dec r13d",
    "jnz 2b",
    "mov r12d, 7",
    // exit_group
    "70: mov edi, r12d",
    "mov eax, 231",
    "syscall",
    "ud2",
    // Prints the file rdi names.
    "50: xor esi, esi",
    "mov eax, 2",
    "syscall",
    "test eax, eax",
    "js 70b",
    "mov edi, eax",
    "lea rsi, [rsp + 8]",
    "mov edx, 4000",
    "xor eax, eax",
    "syscall",
    "test rax, rax",
    "jle 70b",
    "mov rdx, rax",
    "mov edi, 1",
    "lea rsi, [rsp + 8]",
    "mov eax, 1",
    "syscall",
    "ret",
    // Mounts the file system rdx names at rsi.
    "60: mov rdi, rdx",
    "xor r10d, r10d",
    "xor r8d, r8d",
    "mov eax, 165",
    "syscall",
    "test eax, eax",
    "jnz 70b",
    "ret",
    "90: .asciz \"/last\"",
    "91: .asciz \"pstore\"",
    "92: .asciz \"/sys\"",
    "93: .asciz \"sysfs\"",
    "94: .asciz \"/last/console-ramoops-0\"",
    "95: .asciz \"/last/pmsg-ramoops-0\"",
    "96: .asciz \"/pmsg0\"",
    "98: .asciz \"/sys/class/pmsg/pmsg0/dev\"",
    "97: .ascii \"a line\\n\"",
    "keeps_lines_end:",
    ".popsection",
);

// As above, for ARM64.
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".pushsection .rodata.keeps_lines,\"a\",@progbits",
    ".p2align 2",
    ".globl keeps_lines",
    ".globl keeps_lines_end",
    "keeps_lines:",
    "sub sp, sp, #4096",
    // mkdirat, and mount the two file systems. w20: the status of the step that fails.
    "mov x0, #-100",
    "adr x1, 90f",
    "mov x2, #493",
    "mov x8, #34",
    "svc #0",
    "mov x0, #-100",
    "adr x1, 92f",
    "mov x2, #493",
    "mov x8, #34",
    "svc #0",
    "mov w20, #2",
    "adr x1, 90f",
    "adr x2, 91f",
    "bl 60f",
    "mov w20, #3",
    "adr x1, 92f",
    "adr x2, 93f",
    "bl 60f",
    "mov w20, #4",
    "adr x1, 94f",
    "bl 50f",
    "mov w20, #5",
    "adr x1, 95f",
    "bl 50f",
    // Reads the device's number, "<major>:0", into w3.
    "mov w20, #9",
    "mov x0, #-100",
    "adr x1, 98f",
    "mov x2, #0",
    "mov x3, #0",
    "mov x8, #56",
    "svc #0",
    "tbnz w0, #31, 70f",
    "mov x1, sp",
    "mov x2, #16",
    "mov x8, #63",
    "svc #0",
    "cmp x0, #0",
    "b.le 70f",
    "mov w3, #0",
    "mov w5, #10",
    "mov x1, sp",
    "3: ldrb w4, [x1], #1",
    "sub w4, w4, #48",
    "cmp w4, #9",
    "b.hi 4f",
    "madd w3, w3, w5, w4",
    "b 3b",
    // mknodat(AT_FDCWD, /pmsg0, S_IFCHR | 0600, major << 8)
    "4: lsl w3, w3, #8",
    "mov w20, #10",
    "mov x0, #-100",
    "adr x1, 96f",
    "mov x2, #0x2180",
    "mov x8, #33",
    "svc #0",
    "cbnz w0, 70f",
    // openat(AT_FDCWD, /pmsg0, O_WRONLY, 0)
    "mov w20, #6",
    "mov x0, #-100",
    "adr x1, 96f",
    "mov x2, #1",
    "mov x3, #0",
    "mov x8, #56",
    "svc #0",
    "tbnz w0, #31, 70f",
    "mov w21, w0",
    "mov w20, #8",
    "mov w22, #10000",
    "2: mov w0, w21",
    "adr x1, 97f",
    "mov x2, #7",
    "mov x8, #64",
    "svc #0",
    "cmp x0, #7",
    "b.ne 70f",
    "subs w22, w22, #1",
    "b.ne 2b",
    "mov w20, #7",
    // exit_group
    "70: mov w0, w20",
    "mov x8, #94",
    "svc #0",
    "brk #0",
    // Prints the file x1 names.
    "50: mov x0, #-100",
    "mov x2, #0",
    "mov x3, #0",
    "mov x8, #56",
    "svc #0",
    "tbnz w0, #31, 70b",
    "mov x1, sp",
    "mov x2, #4000",
    "mov x8, #63",
    "svc #0",
    "cmp x0, #0",
    "b.le 70b",
    "mov x2, x0",
    "mov x0, #1",
    "mov x1, sp",
    "mov x8, #64",
    "svc #0",
    "ret",
    // Mounts the file system x2 names at x1.
    "60: mov x0, x2",
    "mov x3, #0",
    "mov x4, #0",
    "mov x8, #40",
    "svc #0",
    "cbnz w0, 70b",
    "ret",
    "90: .asciz \"/last\"",
    "91: .asciz \"pstore\"",
    "92: .asciz \"/sys\"",
    "93: .asciz \"sysfs\"",
    "94: .asciz \"/last/console-ramoops-0\"",
    "95: .asciz \"/last/pmsg-ramoops-0\"",
    "96: .asciz \"/pmsg0\"",
    "98: .asciz \"/sys/class/pmsg/pmsg0/dev\"",
    "97: .ascii \"a line\\n\"",
    "keeps_lines_end:",
    ".popsection",
);

extern "C" {
    static keeps_lines: u8;
    static keeps_lines_end: u8;
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn fr49_a_guest_program_on_linux_reads_the_hosts_time_without_a_call() {
    // A host that sealed its vDSO does not let a process move it, and the guest makes the call.
    let smaps = std::fs::read_to_string("/proc/self/smaps").unwrap();
    let vdso = smaps.split_once("[vdso]").expect("the host has no vDSO").1;
    let flags = vdso.lines().find(|line| line.starts_with("VmFlags:"));
    if flags.unwrap().split(' ').any(|flag| flag == "sl") {
        eprintln!("skipped: this host's vDSO is sealed");
        return;
    }
    // SAFETY: both are in the bytes of one section, in this order.
    let code = unsafe {
        let (start, end) = (&raw const reads_the_time, &raw const reads_the_time_end);
        std::slice::from_raw_parts(start, end as usize - start as usize)
    };
    let said = run("guest-linux-time", &elf(code, 0));
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "the program did not end with its status: 4 is a time out of order, 5 one that took long"
    );
}

#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn fr21_what_guest_programs_wrote_last_outlives_the_kernel_and_the_next_boot_has_it() {
    use dsx_process::last_lines::{LastLines, OPTION, ROOM};
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("guest-linux-last-lines");
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .unwrap();
    let lines = LastLines::new(file);
    lines
        .begin(b"the console before\n", b"the programs before\n")
        .unwrap();
    // SAFETY: both are in the bytes of one section, in this order.
    let code = unsafe {
        let (start, end) = (&raw const keeps_lines, &raw const keeps_lines_end);
        std::slice::from_raw_parts(start, end as usize - start as usize)
    };
    let options = [OPTION, path.to_str().unwrap()];
    let said = run_with("guest-linux-lines", &elf(code, 0), &options, "");
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "a step of the program failed: its status says which"
    );
    assert!(said.contains("the console before") && said.contains("the programs before"));
    // The kernel's process is gone, and wrote more than there is room for: the newest are left.
    let written = "a line\n".repeat(10_000);
    let expected = &written.as_bytes()[written.len() - ROOM..];
    assert!(lines.left().unwrap().as_deref() == Some(expected));
}

/// Runs the kernel with `program` as its first, and gives what came out of its console.
fn run(name: &str, program: &[u8]) -> String {
    run_with(name, program, &[], "")
}

/// [`run`], with `options` for the kernel's program and `line` as the kernel's command line.
fn run_with(name: &str, program: &[u8], options: &[&str], line: &str) -> String {
    run_meanwhile(name, program, options, line, None)
}

/// What to do with the kernel's process, by its number, once its console showed a text.
type Meanwhile = (&'static str, Box<dyn FnOnce(u32) + Send>);

/// [`run_with`], and `meanwhile`.
fn run_meanwhile(
    name: &str,
    program: &[u8],
    options: &[&str],
    line: &str,
    mut meanwhile: Option<Meanwhile>,
) -> String {
    let image = std::env::var_os("DSX_TEST_KERNEL_IMAGE").expect("DSX_TEST_KERNEL_IMAGE");
    let kernel = std::env::var_os("DSX_TEST_PROCESS_KERNEL").expect("DSX_TEST_PROCESS_KERNEL");
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let files = folder.join("first.cpio");
    std::fs::write(&files, first_files::with_init(program)).unwrap();

    let mut command = Command::new(kernel);
    command.arg("--first-files").arg(&files);
    command.args(options).arg(image);
    if !line.is_empty() {
        command.arg(line);
    }
    let mut run = command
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
        let mut piece = [0; 4096];
        while let Ok(count @ 1..) = out.read(&mut piece) {
            said.extend(&piece[..count]);
            let shown = |text: &str| said.windows(text.len()).any(|it| it == text.as_bytes());
            if let Some((_, does)) = meanwhile.take_if(|(text, _)| shown(text)) {
                std::thread::spawn(move || does(pid as u32));
            }
        }
        let mut told = Vec::new();
        let _ = errors.read_to_end(&mut told);
        let _ = send.send((said, told, run.wait()));
    });
    let (said, told, status) = match ended.recv_timeout(Duration::from_secs(120)) {
        Ok(ended) => ended,
        Err(_) => {
            // SAFETY: plain values; the process is this test's child, not waited for yet.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            ended.recv().unwrap()
        }
    };
    let said = String::from_utf8_lossy(&said);
    let told = String::from_utf8_lossy(&told);
    println!("{said}\n{told}\nthe kernel's process ended: {status:?}");
    assert!(
        !told.contains("hosted: a processor stands still:"),
        "a processor of the kernel stood still"
    );
    // A status has room for one of the two, and the number of an error may be any.
    let wrong = said.lines().find_map(|line| line.split_once(WRONG));
    if let Some((_, step)) = wrong {
        panic!("{WRONG}{step}: its status is the number of the error the step had");
    }
    said.into_owned()
}

/// The system calls of the programs below, by this processor's numbers.
#[cfg(target_arch = "x86_64")]
mod number {
    pub const WRITE: u64 = 1;
    pub const MMAP: u64 = 9;
    pub const MPROTECT: u64 = 10;
    pub const MUNMAP: u64 = 11;
    pub const MREMAP: u64 = 25;
    pub const CLONE: u64 = 56;
    pub const EXECVE: u64 = 59;
    pub const WAIT4: u64 = 61;
    pub const EXIT_GROUP: u64 = 231;
    pub const OPENAT: u64 = 257;
    pub const MKNODAT: u64 = 259;
    pub const READ: u64 = 0;
    pub const PREAD64: u64 = 17;
    pub const PWRITE64: u64 = 18;
    pub const MOUNT: u64 = 165;
    pub const MKDIRAT: u64 = 258;
    pub const PIPE2: u64 = 293;
}
#[cfg(target_arch = "aarch64")]
mod number {
    pub const WRITE: u64 = 64;
    pub const MMAP: u64 = 222;
    pub const MPROTECT: u64 = 226;
    pub const MUNMAP: u64 = 215;
    pub const MREMAP: u64 = 216;
    pub const CLONE: u64 = 220;
    pub const EXECVE: u64 = 221;
    pub const WAIT4: u64 = 260;
    pub const EXIT_GROUP: u64 = 94;
    pub const OPENAT: u64 = 56;
    pub const MKNODAT: u64 = 33;
    pub const READ: u64 = 63;
    pub const PREAD64: u64 = 67;
    pub const PWRITE64: u64 = 68;
    pub const MOUNT: u64 = 40;
    pub const MKDIRAT: u64 = 34;
    pub const PIPE2: u64 = 59;
}

/// What a program says before the number of the step that did not find what it should.
const WRONG: &str = "the program went wrong at step";

/// A program written as its steps. Each step has one result, which the next looks at.
#[derive(Default)]
struct Steps(Vec<u8>);

#[cfg(target_arch = "x86_64")]
impl Steps {
    /// Puts `value` in the register of number `register`.
    fn put(&mut self, register: u8, value: u64) {
        self.0.extend([0x48 | register >> 3, 0xb8 | (register & 7)]);
        self.0.extend(value.to_le_bytes());
    }

    fn call(&mut self, number: u64, arguments: &[u64]) {
        // rdi, rsi, rdx, r10, r8, r9
        for (register, &value) in [7, 6, 2, 10, 8, 9].into_iter().zip(arguments) {
            self.put(register, value);
        }
        self.put(0, number);
        self.0.extend([0x0f, 0x05]);
    }

    /// Writes `text`, and ends the process with the last result taken from 0 as its status: the
    /// number of the error, if it was one.
    fn fail(&mut self, text: &[u8]) {
        // mov r12, rax
        self.0.extend([0x49, 0x89, 0xc4]);
        self.put(7, 1);
        // lea rsi, [rip + what is between here and the text]
        self.0.extend([0x48, 0x8d, 0x35]);
        let between = self.0.len();
        self.0.extend([0; 4]);
        self.put(2, text.len() as u64);
        self.put(0, number::WRITE);
        self.0.extend([0x0f, 0x05]);
        // mov rdi, r12; neg rdi
        self.0.extend([0x4c, 0x89, 0xe7, 0x48, 0xf7, 0xdf]);
        self.put(0, number::EXIT_GROUP);
        self.0.extend([0x0f, 0x05]);
        let past = (self.0.len() - between - 4) as u32;
        self.0[between..between + 4].copy_from_slice(&past.to_le_bytes());
        self.0.extend(text);
    }

    /// Counts down from `rounds`, which takes the processor and nothing else.
    fn computes(&mut self, rounds: u64) {
        self.put(1, rounds);
        // dec rcx; jnz back to it
        self.0.extend([0x48, 0xff, 0xc9, 0x75, 0xfb]);
    }

    /// The byte at `address`.
    fn read(&mut self, address: u64) {
        self.put(0, address);
        // movzx eax, byte [rax]
        self.0.extend([0x0f, 0xb6, 0x00]);
    }

    fn write(&mut self, address: u64, byte: u8) {
        self.put(0, address);
        // mov byte [rax], byte
        self.0.extend([0xc6, 0x00, byte]);
    }

    /// Does `steps` only where the result is `value`, or only where it is not.
    fn branch(&mut self, value: u64, is: bool, steps: &Steps) {
        // rcx
        self.put(1, value);
        // cmp rax, rcx; then jne or je past the steps
        self.0.extend([0x48, 0x39, 0xc8]);
        self.0.extend([0x0f, if is { 0x85 } else { 0x84 }]);
        self.0.extend((steps.0.len() as u32).to_le_bytes());
        self.0.extend(&steps.0);
    }

    /// Does `steps` again and again until their result is `value`.
    fn until(&mut self, value: u64, steps: &Steps) {
        let from = self.0.len();
        self.0.extend(&steps.0);
        self.put(1, value);
        // cmp rax, rcx; then jne back to the first of the steps
        self.0.extend([0x48, 0x39, 0xc8, 0x0f, 0x85]);
        let back = self.0.len() + 4 - from;
        self.0.extend((-(back as i32)).to_le_bytes());
    }
}

#[cfg(target_arch = "aarch64")]
impl Steps {
    fn word(&mut self, word: u32) {
        self.0.extend(word.to_le_bytes());
    }

    /// Puts `value` in the register of number `register`.
    fn put(&mut self, register: u32, value: u64) {
        for part in 0..4 {
            let bits = (value >> (16 * part)) as u16;
            // movz for the first part, movk for the others
            let how = if part == 0 { 0xd280_0000 } else { 0xf280_0000 };
            self.word(how | part << 21 | u32::from(bits) << 5 | register);
        }
    }

    fn call(&mut self, number: u64, arguments: &[u64]) {
        for (register, &value) in (0..).zip(arguments) {
            self.put(register, value);
        }
        self.put(8, number);
        // svc #0
        self.word(0xd400_0001);
    }

    /// Writes `text`, and ends the process with the last result taken from 0 as its status: the
    /// number of the error, if it was one.
    fn fail(&mut self, text: &[u8]) {
        // mov x19, x0
        self.word(0xaa00_03f3);
        self.put(0, 1);
        let from = self.0.len();
        self.word(0);
        self.put(2, text.len() as u64);
        self.put(8, number::WRITE);
        // svc #0
        self.word(0xd400_0001);
        // neg x0, x19
        self.word(0xcb13_03e0);
        self.put(8, number::EXIT_GROUP);
        self.word(0xd400_0001);
        // adr x1, the text, which is a multiple of four away
        let past = (self.0.len() - from) as u32 / 4;
        let adr = 0x1000_0001 | past << 5;
        self.0[from..from + 4].copy_from_slice(&adr.to_le_bytes());
        self.0.extend(text);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
    }

    /// Counts down from `rounds`, which takes the processor and nothing else.
    fn computes(&mut self, rounds: u64) {
        self.put(9, rounds);
        // subs x9, x9, #1; b.ne back to it
        self.word(0xf100_0529);
        self.word(0x54ff_ffe1);
    }

    /// The byte at `address`.
    fn read(&mut self, address: u64) {
        self.put(9, address);
        // ldrb w0, [x9]
        self.word(0x3940_0120);
    }

    fn write(&mut self, address: u64, byte: u8) {
        self.put(9, address);
        self.put(10, byte.into());
        // strb w10, [x9]
        self.word(0x3900_012a);
    }

    /// Does `steps` only where the result is `value`, or only where it is not.
    fn branch(&mut self, value: u64, is: bool, steps: &Steps) {
        self.put(9, value);
        // cmp x0, x9; then b.ne or b.eq past the steps
        self.word(0xeb09_001f);
        let past = steps.0.len() as u32 / 4 + 1;
        self.word(0x5400_0000 | past << 5 | u32::from(is));
        self.0.extend(&steps.0);
    }

    /// Does `steps` again and again until their result is `value`.
    fn until(&mut self, value: u64, steps: &Steps) {
        let from = self.0.len();
        self.0.extend(&steps.0);
        self.put(9, value);
        // cmp x0, x9; then b.ne back to the first of the steps
        self.word(0xeb09_001f);
        let back = -((self.0.len() - from) as i32 / 4);
        self.word(0x5400_0001 | (back as u32 & 0x7_ffff) << 5);
    }
}

impl Steps {
    /// Says that the step `step` went wrong where the result is not `value`, and ends the process
    /// with the number of the error as its status ([`Steps::fail`]).
    fn expect(&mut self, value: u64, step: u64) {
        let mut end = Steps::default();
        end.fail(format!("{WRONG} {step}\n").as_bytes());
        self.branch(value, false, &end);
    }
}

/// The first byte of the file that stands for a device's memory, and what the processes of
/// [`device_program`] write behind it.
const FILLED: u8 = 0x5a;
const WRITTEN: [u8; 3] = [0x21, 0x33, 0x42];
/// What a process is ended by that touches an address where it has nothing (SIGSEGV).
const NOTHING_THERE: u64 = 11;

/// A program that maps the memory of the host's render node of minor number `minor`, makes a
/// process, and has both use the memory. The new one takes its map away and touches the place.
/// The first gives its map other rights, moves it, and makes another process, which goes on with
/// this same program: that finds the node made already, and touches the place where the map was.
/// Then the guest's kernel copies between the device's memory and its own: a call reads its
/// argument there, another writes its answer there across two pages, and the program reads and
/// writes the memory through its own `/proc/self/mem`. The first writes [`SAID`] at last and ends
/// with [`STATUS`].
fn device_program(minor: u64) -> Vec<u8> {
    const HERE: u64 = -100i64 as u64;
    const PAGE: u64 = 4096;
    const SIZE: u64 = 2 * PAGE;
    const AT: u64 = 0x1000_0000;
    const WORD: u64 = 0x1100_0000;
    const MOVED: u64 = 0x1200_0000;
    let (node, init) = (b"/gpu\0", b"/init\0");
    let (look, proc, mem) = (b"/look\0", b"proc\0", b"/look/self/mem\0");
    let node_at = BASE + HEADERS;
    let init_at = node_at + node.len() as u64;
    let look_at = init_at + init.len() as u64;
    let proc_at = look_at + look.len() as u64;
    let mem_at = proc_at + proc.len() as u64;
    let said_at = mem_at + mem.len() as u64;

    let mut steps = Steps::default();
    // A character device that everybody may read and write, of DRM's major number.
    steps.call(
        number::MKNODAT,
        &[HERE, node_at, 0o020_666, 226 << 8 | minor],
    );
    let mut second = Steps::default();
    second.read(MOVED);
    second.call(number::EXIT_GROUP, &[90]);
    // EEXIST
    steps.branch(-17i64 as u64, true, &second);
    steps.expect(0, 91);
    // To read and write: the first descriptor after the three the program has.
    steps.call(number::OPENAT, &[HERE, node_at, 2, 0]);
    steps.expect(3, 92);
    // Shared, and at that address.
    steps.call(number::MMAP, &[AT, SIZE, 3, 0x11, 3, 0]);
    steps.expect(AT, 93);
    // Memory of its own for wait4's word.
    steps.call(number::MMAP, &[WORD, PAGE, 3, 0x32, u64::MAX, 0]);
    steps.expect(WORD, 94);
    steps.read(AT);
    steps.expect(FILLED.into(), 95);
    steps.write(AT + 1, WRITTEN[0]);

    // The new process has the maker's map, and the same memory in it.
    let mut child = Steps::default();
    child.read(AT + 1);
    child.expect(WRITTEN[0].into(), 80);
    child.write(AT + 2, WRITTEN[1]);
    child.call(number::MUNMAP, &[AT, SIZE]);
    child.expect(0, 81);
    child.read(AT);
    child.call(number::EXIT_GROUP, &[82]);
    // SIGCHLD
    steps.call(number::CLONE, &[17, 0, 0, 0, 0]);
    steps.branch(0, true, &child);
    // Its own is there after the new process was made, before it waits for that.
    steps.read(AT);
    steps.expect(FILLED.into(), 96);
    // How a new process ended: by the signal, or with a status of its own.
    let ended_there = |steps: &mut Steps, otherwise: u64| {
        steps.call(number::WAIT4, &[u64::MAX, WORD, 0, 0]);
        steps.read(WORD + 1);
        steps.expect(0, otherwise);
        steps.read(WORD);
        steps.expect(NOTHING_THERE, otherwise + 1);
    };
    ended_there(&mut steps, 97);
    steps.read(AT + 2);
    steps.expect(WRITTEN[1].into(), 99);

    // To read alone, and to write again.
    steps.call(number::MPROTECT, &[AT, SIZE, 1]);
    steps.expect(0, 100);
    steps.read(AT);
    steps.expect(FILLED.into(), 101);
    steps.call(number::MPROTECT, &[AT, SIZE, 3]);
    steps.expect(0, 102);
    steps.write(AT + 3, WRITTEN[2]);
    // MREMAP_MAYMOVE | MREMAP_FIXED
    steps.call(number::MREMAP, &[AT, SIZE, SIZE, 3, MOVED]);
    steps.expect(MOVED, 103);
    steps.read(MOVED + 3);
    steps.expect(WRITTEN[2].into(), 104);
    // A process that nobody was made from goes on with a program in the same host process.
    let mut child = Steps::default();
    child.read(MOVED);
    child.expect(FILLED.into(), 83);
    child.call(number::EXECVE, &[init_at, 0, 0]);
    child.call(number::EXIT_GROUP, &[84]);
    steps.call(number::CLONE, &[17, 0, 0, 0, 0]);
    steps.branch(0, true, &child);
    ended_there(&mut steps, 105);
    steps.read(MOVED);
    steps.expect(FILLED.into(), 107);
    // The guest's kernel reads what is written into a pipe from the device's memory, and writes
    // what is read from it there, over the end of a page.
    steps.call(number::PIPE2, &[WORD + 16, 0]);
    steps.expect(0, 108);
    steps.call(number::WRITE, &[5, MOVED, 4]);
    steps.expect(4, 109);
    steps.call(number::READ, &[4, MOVED + PAGE - 2, 4]);
    steps.expect(4, 110);
    steps.read(MOVED + PAGE + 1);
    steps.expect(WRITTEN[2].into(), 111);
    // It does the same for a process that reaches memory by its address.
    steps.call(number::MKDIRAT, &[HERE, look_at, 0o755]);
    steps.expect(0, 112);
    steps.call(number::MOUNT, &[proc_at, look_at, proc_at, 0, 0]);
    steps.expect(0, 113);
    steps.call(number::OPENAT, &[HERE, mem_at, 2, 0]);
    steps.expect(6, 114);
    steps.call(number::PREAD64, &[6, WORD + 32, 4, MOVED]);
    steps.expect(4, 115);
    steps.read(WORD + 33);
    steps.expect(WRITTEN[0].into(), 116);
    steps.call(number::PWRITE64, &[6, WORD + 32, 4, MOVED + 8]);
    steps.expect(4, 117);
    steps.read(MOVED + 10);
    steps.expect(WRITTEN[1].into(), 118);
    steps.call(number::WRITE, &[1, said_at, SAID.len() as u64]);
    steps.call(number::EXIT_GROUP, &[STATUS.into()]);

    let mut code = [&node[..], init, look, proc, mem, SAID].concat();
    // An instruction of ARM64 is at a multiple of four.
    code.resize(code.len().next_multiple_of(4), 0);
    let entry = code.len() as u64;
    code.extend(steps.0);
    elf(&code, entry)
}

/// What the program of the next test says once the process it made waits in the kernel.
const ASLEEP: &str = "the new process is about to wait";

/// A program that makes a process, which computes for a while, says [`ASLEEP`] and waits for what nobody
/// writes into a pipe. The program writes [`SAID`] and ends with [`STATUS`] once that one was killed.
fn waits_for_ever() -> Vec<u8> {
    const WORD: u64 = 0x1100_0000;
    let text = format!("{ASLEEP}\n");
    let said_at = BASE + HEADERS + text.len() as u64;
    let mut steps = Steps::default();
    steps.call(number::MMAP, &[WORD, 4096, 3, 0x32, u64::MAX, 0]);
    steps.expect(WORD, 120);
    steps.call(number::PIPE2, &[WORD + 16, 0]);
    steps.expect(0, 121);
    steps.read(WORD + 16);
    steps.expect(3, 122);
    let mut child = Steps::default();
    child.computes(1 << 30);
    child.call(number::WRITE, &[1, BASE + HEADERS, text.len() as u64]);
    child.call(number::READ, &[3, WORD + 32, 1]);
    child.call(number::EXIT_GROUP, &[123]);
    // SIGCHLD
    steps.call(number::CLONE, &[17, 0, 0, 0, 0]);
    steps.branch(0, true, &child);
    steps.call(number::WAIT4, &[u64::MAX, WORD, 0, 0]);
    // By the signal, and not by itself.
    steps.read(WORD);
    steps.expect(9, 124);
    steps.call(number::WRITE, &[1, said_at, SAID.len() as u64]);
    steps.call(number::EXIT_GROUP, &[STATUS.into()]);
    let mut code = [text.as_bytes(), SAID].concat();
    code.resize(code.len().next_multiple_of(4), 0);
    let entry = code.len() as u64;
    code.extend(steps.0);
    elf(&code, entry)
}

/// The parent of `process`, and the processor time it had, as the host counts it.
fn known(process: u32) -> Option<(u32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
    // The name may have any sign in it.
    let words: Vec<_> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some((words[1].parse().ok()?, words[11].parse().ok()?))
}

/// Something of the host's ends the host process of a program whose only thread waits in the kernel. The
/// kernel ends the program, and who waits for it hears so: the thread itself is never to run again.
#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn x_fr35_the_kernel_ends_a_program_whose_process_is_gone_as_it_waits() {
    let ends = |kernel: u32| {
        // It is in the kernel by then. Before that its thread would find out by itself.
        std::thread::sleep(Duration::from_secs(1));
        let below = |mut process: u32| loop {
            match known(process) {
                Some((parent, _)) if parent == kernel => return true,
                Some((parent, _)) if parent > 1 => process = parent,
                _ => return false,
            }
        };
        let all = std::fs::read_dir("/proc").unwrap();
        let busiest = all
            .filter_map(|it| it.ok()?.file_name().to_str()?.parse().ok())
            .filter(|&it| below(it))
            .max_by_key(|&it| known(it).map(|(_, time)| time))
            .expect("the guest has processes");
        println!("host process {busiest} is killed: {:?}", known(busiest));
        // SAFETY: a plain call on a process of the kernel's process, which this test started.
        assert_eq!(unsafe { libc::kill(busiest as i32, libc::SIGKILL) }, 0);
    };
    let said = run_meanwhile(
        "guest-gone",
        &waits_for_ever(),
        &[],
        "",
        Some((ASLEEP, Box::new(ends))),
    );
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "nobody heard that the program was gone"
    );
}

/// The render node of the tests is one file, which a test fills as it needs it. Who holds this has
/// it alone: the tests of this file run at once, and one that made it shorter meanwhile would take
/// the memory away from under the other's program.
static NODE: Mutex<()> = Mutex::new(());

/// The render node, for as long as the first part is kept.
fn node() -> (MutexGuard<'static, ()>, PathBuf) {
    // A test that failed while it held the node left nothing the next one needs.
    let alone = NODE.lock().unwrap_or_else(|failed| failed.into_inner());
    let node = std::env::var_os("DSX_TEST_NODE").expect("DSX_TEST_NODE");
    (alone, node.into())
}

/// The host's kernel maps a device's memory in a guest process, and the guest's kernel has no
/// page of it. A file stands for the render node, which the host's kernel maps the same way.
#[test]
#[ignore = "needs a kernel image, a static host process and a file as a render node (.github/scripts/kernel/with-node.sh)"]
fn fr49_a_devices_memory_outlives_a_fork_and_goes_with_its_map() {
    let (_alone, node) = node();
    let name = node.file_name().unwrap().to_str().unwrap();
    let minor = name.strip_prefix("renderD").unwrap().parse().unwrap();
    let mut filled = vec![0; 8192];
    filled[0] = FILLED;
    std::fs::write(&node, filled).unwrap();
    let said = run("guest-device", &device_program(minor));
    assert!(
        said.contains(std::str::from_utf8(SAID).unwrap().trim_end()),
        "the program did not come to its end"
    );
    let left = std::fs::read(&node).unwrap();
    assert_eq!(left[1..4], WRITTEN, "the processes used another memory");
    assert_eq!(left[4094..4098], left[..4], "what a read wrote there");
    assert_eq!(left[8..12], left[..4], "what was written by address");
}

/// What the file of the host says that [`memory_program`] reads, and a byte of the disk's first
/// page, whose first word is 0.
const WORDS: &[u8] = b"from the host\n";
const MARK: usize = 8;

/// A program whose calls use memory that the host's kernel does not find: pages nobody touched,
/// and one that a new process shares until it is written. Then a thread sleeps on a futex that is
/// not private while the disk's first page is read straight into the futex's page, which takes the
/// page into the guest's kernel and back, and a wake has to find the thread. It ends with
/// [`STATUS`], or says the step that went wrong.
fn memory_program() -> Vec<u8> {
    const HERE: u64 = -100i64 as u64;
    const PAGE: u64 = 4096;
    const AT: u64 = 0x1000_0000;
    const PAGES: u64 = 16;
    const FUTEX: u64 = libc::SYS_futex as u64;
    const PREAD: u64 = libc::SYS_pread64 as u64;
    const WAIT: u64 = libc::FUTEX_WAIT as u64;
    const WAKE: u64 = libc::FUTEX_WAKE as u64;
    const PRIVATE: u64 = libc::FUTEX_PRIVATE_FLAG as u64;
    // CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD
    const THREAD: u64 = 0x1_0f00;
    let failed = |error: i32| -i64::from(error) as u64;
    let page = |index: u64| AT + index * PAGE;

    let mut data = Vec::new();
    let mut place = |bytes: &[u8]| {
        let at = BASE + HEADERS + data.len() as u64;
        data.extend(bytes);
        data.resize(data.len().next_multiple_of(8), 0);
        at
    };
    let time = |seconds: u64, nanoseconds: u64| {
        [seconds.to_le_bytes(), nanoseconds.to_le_bytes()].concat()
    };
    let tenth = place(&time(0, 100_000_000));
    let minute = place(&time(60, 0));
    // A name of its own: a kernel for tests has folders built in, as /host.
    let folder = place(b"/words\0");
    let shared = place(b"shared\0");
    let kind = place(b"hosted\0");
    let options = place(b"uid=0,gid=0\0");
    let file = place(b"/words/words.txt\0");
    let disk = place(b"/disk\0");

    let mut steps = Steps::default();
    // To read and write, private, anonymous and at that address: nothing is there yet.
    steps.call(number::MMAP, &[AT, PAGES * PAGE, 3, 0x32, u64::MAX, 0]);
    steps.expect(AT, 20);
    steps.call(libc::SYS_mkdirat as u64, &[HERE, folder, 0o755]);
    steps.expect(0, 21);
    steps.call(libc::SYS_mount as u64, &[shared, folder, kind, 0, options]);
    steps.expect(0, 22);
    // The first descriptor after the three the program has.
    steps.call(number::OPENAT, &[HERE, file, 0, 0]);
    steps.expect(3, 23);
    // The guest's kernel makes the first read, and lets those that follow pass.
    steps.call(PREAD, &[3, page(0), 8, 0]);
    steps.expect(8, 24);
    steps.call(PREAD, &[3, page(1), 8, 0]);
    steps.expect(8, 25);
    steps.read(page(1));
    steps.expect(WORDS[0].into(), 26);
    // Half in one page and half in the next, of which only the first is there.
    steps.write(page(2), 1);
    steps.call(PREAD, &[3, page(3) - 4, 8, 0]);
    steps.expect(8, 27);
    steps.read(page(3));
    steps.expect(WORDS[4].into(), 28);

    // The word is 0, as in every new page.
    steps.call(FUTEX, &[page(4), WAIT | PRIVATE, 1, 0]);
    steps.expect(failed(libc::EAGAIN), 29);
    steps.call(FUTEX, &[page(5), WAIT | PRIVATE, 0, tenth]);
    steps.expect(failed(libc::ETIMEDOUT), 30);

    // A new process shares the page, so nobody writes it before the guest's kernel copied it.
    steps.write(page(6), 1);
    let mut child = Steps::default();
    child.call(number::EXIT_GROUP, &[0]);
    // SIGCHLD
    steps.call(number::CLONE, &[17, 0, 0, 0, 0]);
    steps.branch(0, true, &child);
    let clock = libc::CLOCK_MONOTONIC as u64;
    steps.call(libc::SYS_clock_gettime as u64, &[clock, page(6)]);
    steps.expect(0, 31);

    // The disk, past the guest's cache.
    steps.call(number::MKNODAT, &[HERE, disk, 0o060_600, 259 << 8]);
    steps.expect(0, 32);
    steps.call(number::OPENAT, &[HERE, disk, libc::O_DIRECT as u64, 0]);
    steps.expect(4, 33);
    let (word, woken) = (page(8), page(9));
    steps.write(woken, 0);
    let mut thread = Steps::default();
    thread.call(FUTEX, &[word, WAIT, 0, minute]);
    thread.expect(0, 40);
    thread.write(woken, 1);
    thread.call(libc::SYS_exit as u64, &[0]);
    steps.call(number::CLONE, &[THREAD, 0, 0, 0, 0]);
    steps.branch(0, true, &thread);
    let mut a_while = Steps::default();
    a_while.call(libc::SYS_nanosleep as u64, &[tenth, 0]);
    // The thread sleeps by then. If it does not yet, the wake finds nobody and is made again.
    steps.0.extend(&a_while.0);
    let mut moved = Steps::default();
    moved.call(PREAD, &[4, word, PAGE, 0]);
    moved.expect(PAGE, 34);
    moved.read(word + MARK as u64);
    moved.expect(FILLED.into(), 35);
    moved.call(FUTEX, &[word, WAKE, 1]);
    steps.until(1, &moved);
    let mut looked = a_while;
    looked.read(woken);
    steps.until(1, &looked);
    steps.call(number::EXIT_GROUP, &[STATUS.into()]);

    let entry = data.len() as u64;
    data.extend(steps.0);
    elf(&data, entry)
}

#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn fr49_a_passed_call_finds_the_programs_memory_and_a_wake_its_thread_wherever_the_page_is() {
    let shared = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("guest-memory-shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("words.txt"), WORDS).unwrap();
    let mut disk = vec![0; 1 << 20];
    disk[MARK] = FILLED;
    std::fs::write(shared.join("disk.img"), disk).unwrap();
    let said = run_with(
        "guest-memory",
        &memory_program(),
        &["--folder", &format!("shared={}", shared.display())],
        "hosted_disk_writable=spare=shared/disk.img",
    );
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "the program did not come to its end"
    );
}

/// An address and a port as the guest's kernel takes them (`struct sockaddr_in`).
fn socket_address(at: std::net::SocketAddrV4) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..2].copy_from_slice(&(libc::AF_INET as u16).to_le_bytes());
    bytes[2..4].copy_from_slice(&at.port().to_be_bytes());
    bytes[4..8].copy_from_slice(&at.ip().octets());
    bytes
}

/// A program that listens and takes datagrams at every address of `port`, connects to `caller` to
/// say so, and writes [`SAID`] to who comes. It ends with [`STATUS`], or says the step
/// that went wrong.
fn listening_program(port: u16, caller: std::net::SocketAddrV4) -> Vec<u8> {
    let every = std::net::SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, port);
    let (every_at, caller_at) = (BASE + HEADERS, BASE + HEADERS + 16);
    let said_at = caller_at + 16;
    let mut data = [socket_address(every), socket_address(caller)].concat();
    data.extend(SAID);
    let (inet, stream) = (libc::AF_INET as u64, libc::SOCK_STREAM as u64);

    let mut steps = Steps::default();
    // The first descriptor after the three the program has.
    steps.call(libc::SYS_socket as u64, &[inet, stream, 0]);
    steps.expect(3, 20);
    steps.call(libc::SYS_bind as u64, &[3, every_at, 16]);
    steps.expect(0, 21);
    steps.call(libc::SYS_listen as u64, &[3, 1]);
    steps.expect(0, 22);
    steps.call(libc::SYS_socket as u64, &[inet, libc::SOCK_DGRAM as u64, 0]);
    steps.expect(4, 23);
    steps.call(libc::SYS_bind as u64, &[4, every_at, 16]);
    steps.expect(0, 24);
    steps.call(libc::SYS_socket as u64, &[inet, stream, 0]);
    steps.expect(5, 25);
    steps.call(libc::SYS_connect as u64, &[5, caller_at, 16]);
    steps.expect(0, 26);
    steps.call(libc::SYS_accept4 as u64, &[3, 0, 0, 0]);
    steps.expect(6, 27);
    steps.call(number::WRITE, &[6, said_at, SAID.len() as u64]);
    steps.expect(SAID.len() as u64, 28);
    steps.call(number::EXIT_GROUP, &[STATUS.into()]);

    // An instruction of ARM64 is at a multiple of four.
    data.resize(data.len().next_multiple_of(4), 0);
    let entry = data.len() as u64;
    data.extend(steps.0);
    elf(&data, entry)
}

/// Its own process makes the sockets for each address, while the thread that listens waits.
#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn fr28_a_guest_program_listens_at_a_port_the_host_has_at_localhost() {
    use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
    // Choosing the address sends nothing.
    let own = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    own.connect("192.0.2.1:9").unwrap();
    let IpAddr::V4(own) = own.local_addr().unwrap().ip() else {
        panic!("an address of IPv4 was asked for");
    };
    let (host, _datagrams) = (0..1000)
        .find_map(|_| {
            let host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let datagrams = UdpSocket::bind(host.local_addr().unwrap()).ok()?;
            Some((host, datagrams))
        })
        .expect("the host gives no port for both");
    let port = host.local_addr().unwrap().port();
    let caller = TcpListener::bind((own, 0)).unwrap();
    let caller_at = SocketAddrV4::new(own, caller.local_addr().unwrap().port());
    let (tell, heard) = std::sync::mpsc::channel();
    // It waits for the guest, and ends with the test when the guest never comes.
    std::thread::spawn(move || {
        let _guest = caller.accept();
        let mut said = Vec::new();
        let came = TcpStream::connect((own, port)).and_then(|mut it| it.read_to_end(&mut said));
        let _ = tell.send(came.map(|_| said));
    });
    let said = run("guest-listens", &listening_program(port, caller_at));
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "the program did not come to its end"
    );
    let heard = heard.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(heard.unwrap(), SAID);
}

/// A program that opens a card of the guest kernel's own, `card`, and the host's render node of
/// minor number `node`, by their numbers, and finds both under their names in /sys. The guest's
/// kernel answers for the card, and the node's memory is the host's. It ends with [`STATUS`], or
/// says the step that went wrong.
fn numbers_program(node: u64, card: u64) -> Vec<u8> {
    const HERE: u64 = -100i64 as u64;
    const PAGE: u64 = 4096;
    const ABOUT: u64 = 0x1000_0000;
    const NODE_AT: u64 = 0x1100_0000;
    // DRM_IOCTL_VERSION, whose argument has the length of the driver's name at its byte 16.
    const VERSION: u64 = 0xc040_6400;
    const NAME_LENGTH: u64 = 16;
    const READ_AND_WRITE: u64 = libc::O_RDWR as u64;

    let mut data = Vec::new();
    let mut place = |text: &str| {
        let at = BASE + HEADERS + data.len() as u64;
        data.extend(text.as_bytes());
        data.push(0);
        at
    };
    let (sys, sysfs) = (place("/sys"), place("sysfs"));
    let (card_at, node_at) = (place("/card"), place("/node"));
    let named = [
        place(&format!("/sys/class/drm/card{card}/dev")),
        place(&format!("/sys/class/drm/renderD{node}/dev")),
        place(&format!("/sys/dev/char/226:{node}/uevent")),
    ];

    let mut steps = Steps::default();
    steps.call(number::MMAP, &[ABOUT, PAGE, 3, 0x32, u64::MAX, 0]);
    steps.expect(ABOUT, 20);
    for (at, minor, otherwise) in [(card_at, card, 21), (node_at, node, 22)] {
        steps.call(number::MKNODAT, &[HERE, at, 0o020_666, 226 << 8 | minor]);
        steps.expect(0, otherwise);
    }
    // The first descriptor after the three the program has.
    steps.call(number::OPENAT, &[HERE, card_at, READ_AND_WRITE, 0]);
    steps.expect(3, 23);
    steps.call(libc::SYS_ioctl as u64, &[3, VERSION, ABOUT]);
    steps.expect(0, 24);
    steps.read(ABOUT + NAME_LENGTH);
    steps.expect("vkms".len() as u64, 25);
    steps.call(number::OPENAT, &[HERE, node_at, READ_AND_WRITE, 0]);
    steps.expect(4, 26);
    steps.call(number::MMAP, &[NODE_AT, PAGE, 3, 0x11, 4, 0]);
    steps.expect(NODE_AT, 27);
    steps.read(NODE_AT);
    steps.expect(FILLED.into(), 28);
    steps.call(libc::SYS_mkdirat as u64, &[HERE, sys, 0o755]);
    steps.expect(0, 29);
    steps.call(libc::SYS_mount as u64, &[sysfs, sys, sysfs, 0, 0]);
    steps.expect(0, 30);
    for (index, path) in named.into_iter().enumerate() {
        let index = index as u64;
        steps.call(number::OPENAT, &[HERE, path, 0, 0]);
        steps.expect(5 + index, 31 + index);
    }
    steps.call(number::EXIT_GROUP, &[STATUS.into()]);

    // An instruction of ARM64 is at a multiple of four.
    data.resize(data.len().next_multiple_of(4), 0);
    let entry = data.len() as u64;
    data.extend(steps.0);
    elf(&data, entry)
}

/// A file stands for the host's render node. Named as the first card's number is, it has the
/// number the guest's own card would get.
#[test]
#[ignore = "needs a kernel image, a static host process and a file as a render node (.github/scripts/kernel/with-node.sh)"]
fn fr49_the_hosts_render_node_and_a_card_of_the_guests_have_their_own_numbers() {
    let (_alone, node) = node();
    let name = node.file_name().unwrap().to_str().unwrap();
    let minor = name.strip_prefix("renderD").unwrap().parse().unwrap();
    std::fs::write(&node, vec![FILLED; 4096]).unwrap();
    // The first number from 0 on that is not the host's.
    let card = u64::from(minor == 0);
    let said = run("guest-numbers", &numbers_program(minor, card));
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "the program did not come to its end"
    );
}
