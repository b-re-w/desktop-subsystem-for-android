//! The kernel's own code in a guest process's compartment, with this test in the kernel's place: the
//! process asks for the pieces of the kernel's memory that the code reaches for, and hands the
//! code's registers over when it needs what only the kernel's process has.
//!
//! Needs a computer whose hypervisor can be used; without one there is nothing to check here and
//! each test says so and passes.
#![cfg(all(windows, target_arch = "x86_64"))]

use dsx_memory::{Access, Change, Pool, PAGE, VIEW};
use dsx_process::kernel::{Asked, Guest};
use dsx_syscall::channel::LEFT_WORDS;
use dsx_syscall::door::{OUTSIDE, REGISTERS_LEN};
use dsx_syscall::x86_64::{FRAME_RFLAGS, FRAME_RIP};
use dsx_syscall::{Compartment, Frame, Reply, Request};
use std::path::Path;
use std::sync::Arc;

const HOST: &str = env!("CARGO_BIN_EXE_dsx-process-host");
const CODE_AT: u64 = 0x40_0000;

/// What the kernel's process alone has.
static OUTSIDE_ONLY: u64 = 7;

/// Gives the process the piece of the kernel's memory it asked for.
fn give(guest: &Guest, pool: &Pool, at: u64) {
    let (handle, made) = pool.piece(at).expect("the piece is there");
    let handle = guest.give_piece(at, handle, made).unwrap();
    assert!(guest.changes.push(Change::Give { at, handle }));
}

#[test]
fn x_fr1_a_call_is_answered_in_the_compartment_and_one_that_needs_the_host_is_handed_over() {
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return;
    }
    // mov eax, 39; syscall; mov edi, eax; mov eax, 186; syscall; ud2
    const PROGRAM: [u8; 18] = [
        0xB8, 0x27, 0, 0, 0, 0x0F, 0x05, 0x89, 0xC7, 0xB8, 0xBA, 0, 0, 0, 0x0F, 0x05, 0x0F, 0x0B,
    ];
    // mov rax, [rdi + 120] (the call's number); cmp eax, 39; jne other;
    // mov qword [rdi + 80], 1234 (its result); ret; other: mov rcx, imm64
    let mut kernel_code = vec![
        0x48, 0x8B, 0x47, 0x78, 0x83, 0xF8, 0x27, 0x75, 0x09, 0x48, 0xC7, 0x47, 0x50, 0xD2, 0x04,
        0, 0, 0xC3, 0x48, 0xB9,
    ];
    let host_word = &raw const OUTSIDE_ONLY as u64;
    kernel_code.extend(host_word.to_le_bytes());
    // mov rax, [rcx]; ret
    let reads_at = kernel_code.len() as u64;
    kernel_code.extend([0x48, 0x8B, 0x01, 0xC3]);

    // The first piece is the process's own business, the second the kernel's code, the fourth its data.
    let (text, code, data) = (2 * PAGE, VIEW, 3 * VIEW);
    let pool = Arc::new(Pool::create(4 * VIEW).unwrap());
    for at in [0, code, data] {
        pool.commit(at, VIEW).unwrap();
    }
    pool.write(text, &PROGRAM).unwrap();
    pool.write(code, &kernel_code).unwrap();
    let base = pool.address(0) as u64;
    let kernel = [base, pool.len(), code, code + PAGE, 0, 0];
    let guest = Guest::start(Path::new(HOST), &pool, 0, 2, kernel, &Asked::default()).unwrap();
    let channel = guest.channel.clone();
    assert!(matches!(channel.next(), Some(Request::Start { .. })));
    assert!(guest.changes.push(Change::Map {
        guest: CODE_AT,
        pages: 1,
        at: text,
        access: Access::READ_EXECUTE,
    }));

    let (stack, door) = (data + 0x2008, data + 0x3000);
    channel.reply(Reply::Enter {
        stack: base + stack,
        door: base + door,
        enter: base + code,
    });
    match channel.next() {
        // The host's number of the thread.
        Some(Request::Done(1..)) => {}
        Some(Request::Done(0)) => {
            eprintln!("skipped: this processor has too few addresses");
            channel.reply(Reply::Exit(0));
            return;
        }
        other => panic!("{other:?}"),
    }
    let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
    (frame[FRAME_RIP], frame[FRAME_RFLAGS]) = (CODE_AT, 2);
    channel.reply(Reply::SetFrame(frame));
    // Its stack first, and then the code.
    for from in [data, code] {
        assert_eq!(channel.next(), Some(Request::Piece { from }));
        give(&guest, &pool, from);
        channel.reply(Reply::Resume);
    }

    // The first call was answered there, and the second reached for the host's word.
    assert_eq!(channel.next(), Some(Request::Outside));
    let word = |at: u64| {
        let mut bytes = [0; 8];
        pool.read(at, &mut bytes).unwrap();
        u64::from_le_bytes(bytes)
    };
    assert_eq!(word(door) as u32, OUTSIDE);
    let words: [u64; LEFT_WORDS] = std::array::from_fn(|index| word(door + 8 + index as u64 * 8));
    let registers = stack - REGISTERS_LEN;
    assert_eq!(words[1], host_word);
    // Below the program's registers is only the address the code returns to.
    assert_eq!(
        (words[7], words[4]),
        (base + registers, base + registers - 8)
    );
    assert_eq!((words[16], words[18]), (base + code + reads_at, host_word));
    // rdi has the first call's result.
    assert_eq!(word(registers + 14 * 8), 1234);
    channel.reply(Reply::Exit(3));
    assert_eq!(guest.wait().unwrap().code(), Some(3));
}

#[test]
fn x_nfr7_the_kernels_code_leaves_when_it_reaches_for_memory_that_is_not_there() {
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return;
    }
    let pool = Arc::new(Pool::create(4 * VIEW).unwrap());
    pool.commit(0, VIEW).unwrap();
    pool.commit(3 * VIEW, VIEW).unwrap();
    pool.write(2 * PAGE, &[0x0F, 0x05]).unwrap();
    let base = pool.address(0) as u64;
    let kernel = [base, pool.len(), VIEW, VIEW + PAGE, 0, 0];
    let guest = Guest::start(Path::new(HOST), &pool, 0, 2, kernel, &Asked::default()).unwrap();
    let channel = guest.channel.clone();
    assert!(matches!(channel.next(), Some(Request::Start { .. })));
    assert!(guest.changes.push(Change::Map {
        guest: CODE_AT,
        pages: 1,
        at: 2 * PAGE,
        access: Access::READ_EXECUTE,
    }));
    channel.reply(Reply::Enter {
        stack: base + 3 * VIEW + 0x2008,
        door: base + 3 * VIEW + 0x3000,
        enter: base + VIEW,
    });
    if !matches!(channel.next(), Some(Request::Done(1..))) {
        eprintln!("skipped: this processor has too few addresses");
        channel.reply(Reply::Exit(0));
        return;
    }
    let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
    (frame[FRAME_RIP], frame[FRAME_RFLAGS]) = (CODE_AT, 2);
    channel.reply(Reply::SetFrame(frame));
    assert_eq!(channel.next(), Some(Request::Piece { from: 3 * VIEW }));
    give(&guest, &pool, 3 * VIEW);
    channel.reply(Reply::Resume);
    assert_eq!(channel.next(), Some(Request::Piece { from: VIEW }));
    channel.reply(Reply::GoOutside);
    assert_eq!(channel.next(), Some(Request::Outside));
    let mut at = [0; 8];
    pool.read(3 * VIEW + 0x3000 + 8 + 16 * 8, &mut at).unwrap();
    assert_eq!(u64::from_le_bytes(at), base + VIEW);
    channel.reply(Reply::Exit(3));
    assert_eq!(guest.wait().unwrap().code(), Some(3));
}
