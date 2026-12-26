//! What the kernel's program ends with, as the process that started it sees it.
#![cfg(all(windows, target_arch = "x86_64"))]

use std::process::{Command, Stdio};

/// A code as an exception's is, which a byte cannot hold and whose lowest byte is 0.
const CODE: u32 = 0xC000_0500;

/// An image that halts with [`CODE`] at once, and the note every kernel has: what its memory must
/// begin at a multiple of, here 1 MiB. It is entered with the host's table in `rdi`.
fn image() -> Vec<u8> {
    const HEADER: usize = 64;
    const SEGMENT: usize = 56;
    const NOTE: usize = HEADER + SEGMENT;
    const CODE_AT: usize = HEADER + 2 * SEGMENT;
    let mut code = vec![
        0x53, // push rbx
        0x48, 0x89, 0xfb, // mov rbx, rdi
        0xbf, // mov edi, CODE
    ];
    code.extend(CODE.to_le_bytes());
    code.extend([
        0xff, 0x53, 0x30, // call [rbx + 48]: halt
        0x0f, 0x0b, // ud2
    ]);
    let size = (CODE_AT + code.len()) as u64;
    let note = [
        &4u32.to_le_bytes()[..],
        &8u32.to_le_bytes(),
        &1u32.to_le_bytes(),
        b"DSX\0",
        &(1u64 << 20).to_le_bytes(),
    ]
    .concat();
    let mut bytes = vec![0u8; CODE_AT];
    let mut put = |at: usize, value: &[u8]| bytes[at..at + value.len()].copy_from_slice(value);
    put(0, &[0x7f, b'E', b'L', b'F', 2, 1, 1]);
    put(16, &3u16.to_le_bytes());
    put(18, &62u16.to_le_bytes());
    put(24, &(CODE_AT as u64).to_le_bytes());
    put(32, &(HEADER as u64).to_le_bytes());
    put(54, &(SEGMENT as u16).to_le_bytes());
    put(56, &2u16.to_le_bytes());
    // All of it is loaded, to read and run, but the note behind it.
    put(HEADER, &1u32.to_le_bytes());
    put(HEADER + 4, &5u32.to_le_bytes());
    put(HEADER + 32, &size.to_le_bytes());
    put(HEADER + 40, &size.to_le_bytes());
    put(NOTE, &4u32.to_le_bytes());
    put(NOTE + 8, &size.to_le_bytes());
    put(NOTE + 32, &(note.len() as u64).to_le_bytes());
    bytes.extend(code);
    bytes.extend(note);
    bytes
}

/// The kernel's program ends with the whole code, and so does the one that runs it in a
/// container: whoever started them tells a crash from a clean end by it.
#[test]
fn nfr5_the_kernels_program_ends_with_the_whole_code_the_kernel_ended_with() {
    let folder = std::env::temp_dir().join(format!("dsx-ended-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let image_at = folder.join("Image");
    std::fs::write(&image_at, image()).unwrap();
    let container = format!("dsx-test-ended-{}", std::process::id());
    let run = |options: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dsx-process-kernel"))
            .args(options)
            .arg(&image_at)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let alone = run(&[]);
    let inside = run(&["--inside", &container]);
    std::fs::remove_dir_all(&folder).unwrap();
    for (how, ended) in [("alone", alone), ("in a container", inside)] {
        assert_eq!(
            ended.status.code().map(|code| code as u32),
            Some(CODE),
            "{how}: {}",
            String::from_utf8_lossy(&ended.stderr)
        );
    }
}
