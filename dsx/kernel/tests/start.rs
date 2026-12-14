//! A kernel is placed in the host's memory, entered with the host's table, and left when it
//! halts.
#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use dsx_kernel::fault::FaultKind;
use dsx_kernel::image::ImageError;
use dsx_kernel::start::{run, Ended, Options, StartError};

const HEADER: usize = 64;
const SEGMENT: usize = 56;
const CODE_AT: usize = HEADER + SEGMENT;
const MESSAGE: &[u8] = b"the kernel is in\n";

/// An image whose code prints [`MESSAGE`], prints the first five bytes of its command line,
/// and halts with code 7. It is entered as the kernel is: a System V call with the host's
/// table in `rdi`.
fn sample() -> Vec<u8> {
    let mut code: Vec<u8> = Vec::new();
    code.extend([0x53]); // push rbx
    code.extend([0x48, 0x89, 0xfb]); // mov rbx, rdi
    code.extend([0x48, 0x8d, 0x3d, 30, 0, 0, 0]); // lea rdi, [rip + message]
    code.extend([0xbe, MESSAGE.len() as u8, 0, 0, 0]); // mov esi, length
    code.extend([0xff, 0x53, 0x28]); // call [rbx + 40]: print
    code.extend([0x48, 0x8b, 0x7b, 0x20]); // mov rdi, [rbx + 32]: the command line
    code.extend([0xbe, 5, 0, 0, 0]); // mov esi, 5
    code.extend([0xff, 0x53, 0x28]); // call [rbx + 40]: print
    code.extend([0xbf, 7, 0, 0, 0]); // mov edi, 7
    code.extend([0xff, 0x53, 0x30]); // call [rbx + 48]: halt
    code.extend([0x0f, 0x0b]); // ud2
    assert_eq!(code.len(), 41, "the message follows the code");
    code.extend(MESSAGE);
    image_of(&code)
}

/// An image that is `code` and nothing else, entered at its first byte.
fn image_of(code: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0u8; CODE_AT];
    bytes[..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[6] = 1;
    bytes[16..18].copy_from_slice(&3u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&62u16.to_le_bytes());
    bytes[24..32].copy_from_slice(&(CODE_AT as u64).to_le_bytes());
    bytes[32..40].copy_from_slice(&(HEADER as u64).to_le_bytes());
    bytes[54..56].copy_from_slice(&(SEGMENT as u16).to_le_bytes());
    bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
    let size = (CODE_AT + code.len()) as u64;
    bytes[HEADER..HEADER + 4].copy_from_slice(&1u32.to_le_bytes());
    bytes[HEADER + 4..HEADER + 8].copy_from_slice(&5u32.to_le_bytes());
    bytes[HEADER + 32..HEADER + 40].copy_from_slice(&size.to_le_bytes());
    bytes[HEADER + 40..HEADER + 48].copy_from_slice(&size.to_le_bytes());
    bytes.extend(code);
    bytes
}

const CODE: u64 = CODE_AT as u64;

/// One kernel runs in a process, and the tests of this file share theirs.
static ONE_KERNEL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn alone() -> std::sync::MutexGuard<'static, ()> {
    ONE_KERNEL.lock().unwrap_or_else(|held| held.into_inner())
}

fn options() -> Options {
    Options {
        memory: 1 << 20,
        map_range: 1 << 20,
        command_line: "quiet loglevel=0".into(),
    }
}

#[test]
fn fr48_a_kernel_is_entered_with_the_hosts_table_and_left_when_it_halts() {
    let _alone = alone();
    let image = sample();
    // Twice: leaving the kernel puts the host's thread back as it was, so it can enter again.
    for _ in 0..2 {
        let mut printed = Vec::new();
        let code = run(&image, &options(), &mut |text| printed.push(text.to_vec()))
            .expect("the kernel starts");
        assert_eq!(code, Ended::Halted(7), "the code the kernel halted with");
        assert_eq!(printed, [MESSAGE.to_vec(), b"quiet".to_vec()]);
    }
}

#[test]
fn fr48_a_kernel_with_nothing_to_run_waits_in_the_host_until_its_timer_runs_out() {
    let _alone = alone();
    // Asks for the timer 20 ms from now, waits for an interrupt, and halts with the word of
    // waiting interrupts.
    let waits = image_of(&[
        0x53, // push rbx
        0x48, 0x89, 0xfb, // mov rbx, rdi
        0xbf, 0x00, 0x2d, 0x31, 0x01, // mov edi, 20_000_000
        0xff, 0x53, 0x48, // call [rbx + 72]: timer
        0xff, 0x53, 0x50, // call [rbx + 80]: idle
        0x48, 0x8b, 0x43, 0x38, // mov rax, [rbx + 56]: the word of waiting interrupts
        0x8b, 0x38, // mov edi, [rax]
        0xff, 0x53, 0x30, // call [rbx + 48]: halt
        0x0f, 0x0b, // ud2
    ]);
    let before = std::time::Instant::now();
    let ended = run(&waits, &options(), &mut |_| {}).unwrap();
    assert_eq!(ended, Ended::Halted(1), "the timer's interrupt waits");
    assert!(
        before.elapsed() >= std::time::Duration::from_millis(20),
        "the kernel waited for its timer: {:?}",
        before.elapsed()
    );
}

#[test]
fn fr48_the_kernels_clock_counts_nanoseconds_and_never_goes_back() {
    let _alone = alone();
    // Reads the clock, spins until it has moved on by a millisecond, and halts with 5. A
    // clock that stood still or went back would never let it halt.
    let spins = image_of(&[
        0x53, // push rbx
        0x48, 0x89, 0xfb, // mov rbx, rdi
        0x41, 0x54, // push r12
        0x50, // push rax: the stack is 16 bytes aligned again
        0xff, 0x53, 0x40, // call [rbx + 64]: clock
        0x49, 0x89, 0xc4, // mov r12, rax
        0x49, 0x81, 0xc4, 0x40, 0x42, 0x0f, 0x00, // add r12, 1_000_000
        0xff, 0x53, 0x40, // again: call [rbx + 64]
        0x4c, 0x39, 0xe0, // cmp rax, r12
        0x72, 0xf8, // jb again
        0xbf, 0x05, 0x00, 0x00, 0x00, // mov edi, 5
        0xff, 0x53, 0x30, // call [rbx + 48]: halt
        0x0f, 0x0b, // ud2
    ]);
    let before = std::time::Instant::now();
    let ended = run(&spins, &options(), &mut |_| {}).unwrap();
    assert_eq!(ended, Ended::Halted(5));
    assert!(before.elapsed() >= std::time::Duration::from_millis(1));
}

#[test]
fn nfr5_a_fault_in_the_kernels_code_is_reported_and_the_host_process_goes_on() {
    let _alone = alone();
    let mut printed = Vec::new();
    let mut output = |text: &[u8]| printed.push(text.to_vec());

    // An instruction that cannot run, after two that can.
    let stuck = image_of(&[0x90, 0x90, 0x0f, 0x0b]);
    let Ended::Faulted(fault) = run(&stuck, &options(), &mut output).unwrap() else {
        panic!("the kernel faulted");
    };
    assert_eq!(fault.kind, FaultKind::Instruction);
    assert_eq!(fault.at, CODE + 2, "where the instruction is in the image");
    assert_eq!(
        fault.to_string(),
        format!(
            "the kernel ran an instruction that cannot run at image offset {:#x}",
            CODE + 2
        )
    );

    // A write to an address where nothing is: mov qword ptr [0x1000], 0.
    let astray = image_of(&[
        0x48, 0xc7, 0x04, 0x25, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);
    let Ended::Faulted(fault) = run(&astray, &options(), &mut output).unwrap() else {
        panic!("the kernel faulted");
    };
    assert_eq!(fault.kind, FaultKind::Access);
    assert_eq!(fault.at, CODE);
    assert_eq!(fault.address, Some(0x1000));

    // The host's thread is as it was: a kernel that works still runs, and says so.
    let ended = run(&sample(), &options(), &mut output).unwrap();
    assert_eq!(ended, Ended::Halted(7));
    assert_eq!(printed, [MESSAGE.to_vec(), b"quiet".to_vec()]);
}

/// Room after the code for a stack of the image's own.
const OWN_STACK: usize = 65536;

#[test]
fn fr48_a_kernel_on_a_stack_of_its_own_calls_the_host_and_is_left_from_there() {
    let _alone = alone();
    // Moves to a stack inside its own image, as the kernel does for its first task, and
    // halts with 9 from there.
    let mut code = vec![
        0x48, 0x89, 0xfb, // mov rbx, rdi
        0x48, 0x8d, 0x25, 0xde, 0xff, 0x00, 0x00, // lea rsp, [rip + 65502]: 16 bytes aligned
        0xbf, 0x09, 0x00, 0x00, 0x00, // mov edi, 9
        0xff, 0x53, 0x30, // call [rbx + 48]: halt
        0x0f, 0x0b, // ud2
    ];
    code.resize(OWN_STACK, 0);
    for _ in 0..2 {
        let ended = run(&image_of(&code), &options(), &mut |_| {}).unwrap();
        assert_eq!(ended, Ended::Halted(9));
    }
}

#[test]
fn nfr5_a_fault_on_a_stack_of_the_kernels_own_is_still_reported() {
    let _alone = alone();
    let mut code = vec![
        0x48, 0x8d, 0x25, 0xe9, 0xff, 0x00, 0x00, // lea rsp, [rip + 65513]
        0x0f, 0x0b, // ud2
    ];
    code.resize(OWN_STACK, 0);
    let Ended::Faulted(fault) = run(&image_of(&code), &options(), &mut |_| {}).unwrap() else {
        panic!("the kernel faulted");
    };
    assert_eq!(fault.kind, FaultKind::Instruction);
    assert_eq!(fault.at, CODE + 7);

    // And the host's thread is as it was.
    let ended = run(&sample(), &options(), &mut |_| {}).unwrap();
    assert_eq!(ended, Ended::Halted(7));
}

#[test]
fn nfr5_a_kernel_that_cannot_be_started_is_an_error_with_the_reason() {
    let _alone = alone();
    let image = sample();
    let mut nothing = |_: &[u8]| panic!("nothing ran, so nothing is printed");

    let small = Options {
        memory: 4096,
        ..options()
    };
    assert_eq!(
        run(&image, &small, &mut nothing).unwrap_err().to_string(),
        "the kernel's image takes 4096 bytes and its memory is only 4096"
    );

    let split = Options {
        command_line: "a\0b".into(),
        ..options()
    };
    assert!(matches!(
        run(&image, &split, &mut nothing),
        Err(StartError::CommandLine)
    ));

    let ragged = Options {
        memory: (1 << 20) + 1,
        ..options()
    };
    assert!(matches!(
        run(&image, &ragged, &mut nothing),
        Err(StartError::Memory(_))
    ));

    assert!(matches!(
        run(&image[..40], &options(), &mut nothing),
        Err(StartError::Image(ImageError::Truncated("header")))
    ));
}

#[test]
fn fr48_a_second_kernel_in_the_same_process_is_refused_while_one_runs() {
    let _alone = alone();
    let image = sample();
    let mut refused = None;
    let ended = run(&image, &options(), &mut |_| {
        // The first kernel is printing, so it is running: a second cannot start now.
        refused.get_or_insert_with(|| run(&image, &options(), &mut |_| {}));
    })
    .unwrap();
    assert_eq!(ended, Ended::Halted(7));
    assert!(matches!(refused, Some(Err(StartError::AlreadyRunning))));
}
