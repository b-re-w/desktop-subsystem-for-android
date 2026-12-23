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

/// A static x86_64 program that waits, starts a thread that ends at once, waits again, writes
/// [`SAID`] to its output and ends with [`STATUS`]. The kernel asks the host process's first
/// thread for the new one after that had nothing to do for a while.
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

// A program that prints the last lines of the boot before, the console's and then the programs', and
// writes ten thousand lines of its own to /dev/pmsg0. It ends with status 7, and with another one
// when a call failed.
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
    // open(/dev/pmsg0, O_WRONLY)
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
    "92: .asciz \"/dev\"",
    "93: .asciz \"devtmpfs\"",
    "94: .asciz \"/last/console-ramoops-0\"",
    "95: .asciz \"/last/pmsg-ramoops-0\"",
    "96: .asciz \"/dev/pmsg0\"",
    "97: .ascii \"a line\\n\"",
    "keeps_lines_end:",
    ".popsection",
);

extern "C" {
    static keeps_lines: u8;
    static keeps_lines_end: u8;
    static reads_the_time: u8;
    static reads_the_time_end: u8;
}

#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn fr49_a_guest_program_runs_in_its_own_host_process_on_linux() {
    let said = run_as_first(&program(), "guest-linux", &[]);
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
    run_as_first(&elf(code), "guest-linux-time", &[]);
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
    let said = run_as_first(&elf(code), "guest-linux-lines", &options);
    assert!(said.contains("the console before") && said.contains("the programs before"));
    // The kernel's process is gone, and wrote more than there is room for: the newest are left.
    let written = "a line\n".repeat(10_000);
    let expected = &written.as_bytes()[written.len() - ROOM..];
    assert!(lines.left().unwrap().as_deref() == Some(expected));
}

/// Runs the kernel with `program` as its first one, `/init`, which must end with [`STATUS`], and
/// gives what came out of the kernel's console. The kernel's program gets `options` too.
fn run_as_first(program: &[u8], name: &str, options: &[&str]) -> String {
    let image = std::env::var_os("DSX_TEST_KERNEL_IMAGE").expect("DSX_TEST_KERNEL_IMAGE");
    let kernel = std::env::var_os("DSX_TEST_PROCESS_KERNEL").expect("DSX_TEST_PROCESS_KERNEL");
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let files = folder.join("first.cpio");
    std::fs::write(&files, first_files::with_init(program)).unwrap();

    let mut run = Command::new(kernel)
        .arg("--first-files")
        .arg(&files)
        .args(options)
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
