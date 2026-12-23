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
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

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

/// A program that may be anywhere, of the machine code `code`, whose one segment takes `span`
/// addresses. Only its first page is ever used: the rest is past the file's end.
fn elf(code: &[u8], span: u64) -> Vec<u8> {
    const HEADERS: u64 = 64 + 56;
    let mut elf = Vec::new();
    elf.extend(b"\x7fELF\x02\x01\x01\0");
    elf.extend([0u8; 8]);
    elf.extend(3u16.to_le_bytes()); // ET_DYN
    elf.extend(62u16.to_le_bytes()); // EM_X86_64
    elf.extend(1u32.to_le_bytes());
    elf.extend(HEADERS.to_le_bytes()); // entry
    elf.extend(64u64.to_le_bytes()); // program headers
    elf.extend(0u64.to_le_bytes()); // section headers
    elf.extend(0u32.to_le_bytes());
    elf.extend(64u16.to_le_bytes());
    elf.extend(56u16.to_le_bytes());
    elf.extend(1u16.to_le_bytes());
    elf.extend(64u16.to_le_bytes());
    elf.extend(0u16.to_le_bytes());
    elf.extend(0u16.to_le_bytes());
    // PT_LOAD, readable and executable
    elf.extend(1u32.to_le_bytes());
    elf.extend(5u32.to_le_bytes());
    elf.extend(0u64.to_le_bytes()); // in the file
    elf.extend(0u64.to_le_bytes()); // address
    elf.extend(0u64.to_le_bytes());
    elf.extend(span.to_le_bytes());
    elf.extend(span.to_le_bytes());
    elf.extend(0x1000u64.to_le_bytes());
    assert_eq!(elf.len() as u64, HEADERS);
    elf.extend(code);
    elf
}

/// exit_group(status)
fn end_with(status: u8) -> [u8; 12] {
    [0xb8, 231, 0, 0, 0, 0xbf, status, 0, 0, 0, 0x0f, 0x05]
}

/// Runs `/second` in its own place.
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
    elf(&code, FIRST)
}

/// Writes [`SAID`] to its output and ends with [`STATUS`].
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
    elf(&code, SECOND)
}

#[test]
#[ignore = "needs a kernel image and a static host process (DSX_TEST_KERNEL_IMAGE, DSX_TEST_PROCESS_KERNEL)"]
fn x_fr4_a_program_runs_in_place_of_another_wherever_the_kernel_puts_it() {
    let image = std::env::var_os("DSX_TEST_KERNEL_IMAGE").expect("DSX_TEST_KERNEL_IMAGE");
    let kernel = std::env::var_os("DSX_TEST_PROCESS_KERNEL").expect("DSX_TEST_PROCESS_KERNEL");
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("exec-linux");
    std::fs::create_dir_all(&folder).unwrap();
    let files = folder.join("first.cpio");
    let programs = [("init", &first()[..]), ("second", &second()[..])];
    std::fs::write(&files, first_files::with_programs(&programs)).unwrap();

    let mut run = Command::new(kernel)
        .arg("--first-files")
        .arg(&files)
        .arg(image)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("the kernel's process did not start");
    let pid = run.id() as libc::pid_t;
    let mut out = run.stdout.take().unwrap();
    let (send, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = out.read_to_end(&mut said);
        let _ = send.send((said, run.wait()));
    });
    let (said, status) = ended
        .recv_timeout(Duration::from_secs(120))
        .unwrap_or_else(|_| {
            // SAFETY: plain values; the process is this test's child, not waited for yet.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            ended.recv().unwrap()
        });
    let said = String::from_utf8_lossy(&said);
    println!("{said}\nthe kernel's process ended: {status:?}");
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
