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
use std::time::Duration;

/// What the program writes before it ends.
const SAID: &[u8] = b"fr49: a guest program runs on a Linux host\n";

/// The status the program ends with, which the kernel reports when its first program ends.
const STATUS: u8 = 7;

/// Where the program is loaded in the guest.
const BASE: u64 = 0x40_0000;

/// The ELF number of this computer's processor.
#[cfg(target_arch = "x86_64")]
const MACHINE: u16 = 62;
#[cfg(target_arch = "aarch64")]
const MACHINE: u16 = 183;

/// Code that waits, starts a thread that ends at once, waits again, makes a process that ends at
/// once, waits for it, writes the words behind it, [`SAID`], and ends with [`STATUS`]. The kernel
/// asks the host process's first thread for the new one after that had nothing to do for a while.
/// As the process is made, the kernel says anew what its maker has at every address.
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
    // fork(). The new process, which finds 0: exit(0). Its maker goes on past it.
    code.extend([0xb8, 57, 0, 0, 0, 0x0f, 0x05, 0x85, 0xc0, 0x75, 9]);
    code.extend([0xb8, 60, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05]);
    // wait4(-1, 0, 0, 0)
    code.extend([0xb8, 61, 0, 0, 0, 0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff]);
    code.extend([0x31, 0xf6, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0x0f, 0x05]);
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
        // clone(SIGCHLD, 0, 0, 0, 0): a new process, as fork() makes it.
        put(0, 17),
        put(1, 0),
        put(2, 0),
        put(3, 0),
        put(4, 0),
        put(8, 220),
        SVC,
        // The new process, which finds 0: exit(0). Its maker goes on past it: cbnz x0
        0xb500_0000 | 4 << 5,
        put(0, 0),
        put(8, 93),
        SVC,
        // wait4(-1, 0, 0, 0): movn x0, #0
        0x9280_0000,
        put(1, 0),
        put(2, 0),
        put(3, 0),
        put(8, 260),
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

/// A static program of [`code`].
fn program() -> Vec<u8> {
    const HEADERS: u64 = 64 + 56;
    let mut code = code();
    code.extend(SAID);
    let total = HEADERS + code.len() as u64;

    let mut elf = Vec::new();
    elf.extend(b"\x7fELF\x02\x01\x01\0");
    elf.extend([0u8; 8]);
    elf.extend(2u16.to_le_bytes()); // ET_EXEC
    elf.extend(MACHINE.to_le_bytes());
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

/// The guest's first files: the program as `/init`, the kernel's first program.
fn first_files() -> Vec<u8> {
    first_files::with_init(&program())
}

#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn fr49_a_guest_program_runs_in_its_own_host_process_on_linux() {
    let image = std::env::var_os("DSX_TEST_KERNEL_IMAGE").expect("DSX_TEST_KERNEL_IMAGE");
    let kernel = std::env::var_os("DSX_TEST_PROCESS_KERNEL").expect("DSX_TEST_PROCESS_KERNEL");
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("guest-linux");
    std::fs::create_dir_all(&folder).unwrap();
    let files = folder.join("first.cpio");
    std::fs::write(&files, first_files()).unwrap();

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
