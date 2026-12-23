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
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod first_files;

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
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

/// A static x86_64 program that waits, starts a thread that ends at once, waits again, registers
/// itself for barriers, makes a process that has one, waits for it, writes [`SAID`] to its output and ends with
/// [`STATUS`]. The kernel asks the host process's first thread for the new one after that had
/// nothing to do for a while. As the process is made, the kernel says anew what its maker has at
/// every address. The new process never registers itself: its maker did, and that is enough on
/// Linux.
fn program() -> Vec<u8> {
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
    code.extend(SAID);
    elf(&code)
}

/// A static x86_64 program of `code`, which it starts at the first byte of.
fn elf(code: &[u8]) -> Vec<u8> {
    const HEADERS: u64 = 64 + 56;
    let total = HEADERS + code.len() as u64;

    let mut elf = Vec::new();
    elf.extend(b"\x7fELF\x02\x01\x01\0");
    elf.extend([0u8; 8]);
    elf.extend(2u16.to_le_bytes()); // ET_EXEC
    elf.extend(62u16.to_le_bytes()); // EM_X86_64
    elf.extend(1u32.to_le_bytes());
    elf.extend((BASE + HEADERS).to_le_bytes()); // entry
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

// A program that reads the time through the vDSO the kernel gave it. It ends with status 7 when
// what the vDSO says is always between what two system calls say, and reading the time there
// took less than the calls, and with another one when not. It refers to nothing by address, and
// keeps what it needs on its stack.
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

extern "C" {
    static reads_the_time: u8;
    static reads_the_time_end: u8;
}

#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn fr49_a_guest_program_runs_in_its_own_host_process_on_linux() {
    let said = run_as_first(&program(), "guest-linux");
    assert!(
        said.contains(std::str::from_utf8(SAID).unwrap().trim_end()),
        "the program's line did not come out of the kernel's console"
    );
}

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
    run_as_first(&elf(code), "guest-linux-time");
}

/// Runs the kernel with `program` as its first one, `/init`, which must end with [`STATUS`], and
/// gives what came out of the kernel's console.
fn run_as_first(program: &[u8], name: &str) -> String {
    let image = std::env::var_os("DSX_TEST_KERNEL_IMAGE").expect("DSX_TEST_KERNEL_IMAGE");
    let kernel = std::env::var_os("DSX_TEST_PROCESS_KERNEL").expect("DSX_TEST_PROCESS_KERNEL");
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let files = folder.join("first.cpio");
    std::fs::write(&files, first_files::with_init(program)).unwrap();

    let mut run = Command::new(kernel)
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
        said.contains("Run /init as init process"),
        "the kernel did not start its first program"
    );
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "the program did not end with its status"
    );
    said.into_owned()
}
