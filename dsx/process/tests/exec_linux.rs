//! A guest program on a Linux host that runs another program in its place, which its host process
//! goes on with. The host's pages stay where they are in that process, and the kernel has to
//! place the new program around them.
//!
//! The kernel chooses where a program goes at random. These two are so long that the second one
//! would be over the host's pages wherever the kernel puts it, if it did not know of them.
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

/// Runs the kernel with `programs`, the first of them `/init`, and looks for what the second said
/// and how it ended.
fn run(name: &str, programs: &[(&str, &[u8])]) {
    let image = std::env::var_os("DSX_TEST_KERNEL_IMAGE").expect("DSX_TEST_KERNEL_IMAGE");
    let kernel = std::env::var_os("DSX_TEST_PROCESS_KERNEL").expect("DSX_TEST_PROCESS_KERNEL");
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let files = folder.join("first.cpio");
    std::fs::write(&files, first_files::with_programs(programs)).unwrap();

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
    let (said, told, status) = ended
        .recv_timeout(Duration::from_secs(120))
        .unwrap_or_else(|_| {
            // SAFETY: plain values; the process is this test's child, not waited for yet.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            ended.recv().unwrap()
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
        "the second program did not run"
    );
    assert!(
        said.contains(&format!(
            "Attempted to kill init! exitcode=0x{:08x}",
            u32::from(STATUS) << 8
        )),
        "the second program did not end with its status"
    );
}
