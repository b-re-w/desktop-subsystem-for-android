//! The kernel's calls about a guest's processes, answered by host processes: what the kernel
//! takes from an address space is gone for every thread of the process.
//!
//! These need the computer's hypervisor. Where it is off, each test says so and passes without
//! running.
#![cfg(windows)]

use dsx_kernel::shown::Shown;
use dsx_kernel::spaces::{Left, Registers, Spaces, FLAGS, IP, REGISTERS};
use dsx_memory::{Access, Pool, PAGE, VIEW};
use dsx_process::guests::Guests;
use dsx_syscall::Compartment;
use std::sync::atomic::AtomicU64;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_dsx-process-host");
const CODE_AT: u64 = 0x40_0000;
const DATA_AT: u64 = 0x60_0000;
/// Where the pages are in the kernel's memory, behind the two of the queue.
const CODE: u64 = 2 * PAGE;
const DATA: u64 = 3 * PAGE;
const QUEUE_PAGES: u64 = 2;
const SOON: Duration = Duration::from_secs(5);

fn counter(pool: &Pool) -> u64 {
    let mut bytes = [0; 8];
    pool.read(DATA, &mut bytes).unwrap();
    u64::from_le_bytes(bytes)
}

/// A thread adds to a word of its page without end, on one of the kernel's processors. On
/// another, the kernel changes `others` pages elsewhere and takes the page away, and hears
/// that this is settled. From then on the page is the kernel's to use for something else.
fn a_page_taken_away_is_gone(others: u64) {
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return;
    }
    // again: inc qword [DATA_AT]; jmp again
    let code = [0x48, 0xFF, 0x04, 0x25, 0x00, 0x00, 0x60, 0x00, 0xEB, 0xF6];
    let pool = Arc::new(Pool::create(16 * PAGE).unwrap());
    pool.commit(0, 4 * PAGE).unwrap();
    pool.write(CODE, &code).unwrap();
    let guests = Guests::new(HOST.into());
    guests.begin(&pool);
    let space = guests.open(0, QUEUE_PAGES).unwrap();
    guests.map(space, CODE_AT, 1, CODE, Access::READ_EXECUTE);
    guests.map(space, DATA_AT, 1, DATA, Access::READ_WRITE);
    let thread = guests.thread_open(space).unwrap();

    std::thread::scope(|scope| {
        let (left, why) = mpsc::channel();
        let guests = &guests;
        scope.spawn(move || {
            let mut registers: Registers = [0; REGISTERS];
            registers[IP] = CODE_AT;
            registers[FLAGS] = 0x202;
            let nothing = AtomicU64::new(0);
            left.send(guests.run(1, thread, &mut registers, true, &nothing))
        });
        let began = Instant::now();
        while counter(&pool) == 0 && began.elapsed() < SOON {
            std::thread::yield_now();
        }

        for page in 0..others {
            guests.unmap(space, DATA_AT + (1 + page) * PAGE, 1);
        }
        guests.unmap(space, DATA_AT, 1);
        guests.settle(space);
        let settled = counter(&pool);
        std::thread::sleep(Duration::from_millis(20));
        let later = counter(&pool);
        let why = why.recv_timeout(SOON);
        // A thread that still runs is taken out, for the test to end.
        guests.interrupt(1);

        assert_ne!(settled, 0, "the thread never ran");
        assert_eq!(later, settled, "the thread wrote to a page it has no more");
        assert_eq!(
            why,
            Ok(Left::Memory {
                address: DATA_AT,
                access: Access {
                    read: false,
                    write: true,
                    execute: false
                }
            })
        );
    });
    guests.close(space);
}

/// Two processes add to a word of a file that both map, and the file has what they wrote. Then
/// the kernel takes the pages away while both wait in it, and the host may shorten the file.
#[test]
fn fr51_processes_write_a_mapped_file_and_let_go_of_it_while_they_wait() {
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return;
    }
    let path = std::env::temp_dir().join(format!("dsx-mapped-{}", std::process::id()));
    std::fs::write(&path, vec![0; (VIEW + PAGE) as usize]).unwrap();
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let word = || std::fs::read(&path).unwrap()[VIEW as usize];
    // again: inc qword [DATA_AT]; syscall; jmp again
    let code = [
        0x48, 0xFF, 0x04, 0x25, 0x00, 0x00, 0x60, 0x00, 0x0F, 0x05, 0xEB, 0xF4,
    ];
    let pool = Arc::new(Pool::with_room(VIEW, 2 * VIEW).unwrap());
    pool.commit(0, VIEW).unwrap();
    let code_page = 2 * QUEUE_PAGES * PAGE;
    pool.write(code_page, &code).unwrap();
    let shown = Shown::new(pool.clone());
    let guests = Guests::new(HOST.into());
    guests.begin(&pool);
    let nothing = AtomicU64::new(0);

    // The file's second piece, which has one page, in the room's second place.
    let piece = 2 * VIEW;
    assert_eq!(shown.show(1, &file, VIEW, piece, true).unwrap(), PAGE);
    let mut registers: Registers = [0; REGISTERS];
    registers[IP] = CODE_AT;
    registers[FLAGS] = 0x202;
    let made: Vec<(u64, u64)> = (0..2)
        .map(|index| {
            let space = guests
                .open(index * QUEUE_PAGES * PAGE, QUEUE_PAGES)
                .unwrap();
            guests.map(space, CODE_AT, 1, code_page, Access::READ_EXECUTE);
            guests.map(space, DATA_AT, 1, piece, Access::READ_WRITE);
            (space, guests.thread_open(space).unwrap())
        })
        .collect();
    for (index, (_, thread)) in made.iter().enumerate() {
        let left = guests.run(0, *thread, &mut registers.clone(), true, &nothing);
        assert_eq!(left, Left::Syscall);
        assert_eq!(usize::from(word()), index + 1);
    }

    for (space, _) in &made {
        guests.unmap(*space, DATA_AT, 1);
    }
    assert!(file.set_len(1).is_err(), "the file is held");
    shown.hide(piece, &guests).unwrap();
    file.set_len(1).unwrap();

    // The page is not there now, and the file can be mapped again as it is by then.
    let (space, thread) = made[0];
    let left = guests.run(0, thread, &mut registers.clone(), false, &nothing);
    assert!(matches!(
        left,
        Left::Memory {
            address: DATA_AT,
            ..
        }
    ));
    assert_eq!(shown.show(1, &file, 0, VIEW, true).unwrap(), PAGE);
    guests.map(space, DATA_AT, 1, VIEW, Access::READ_WRITE);
    let left = guests.run(0, thread, &mut registers.clone(), false, &nothing);
    assert_eq!(left, Left::Syscall);
    assert_eq!(std::fs::read(&path).unwrap(), [1]);

    guests.unmap(space, DATA_AT, 1);
    shown.hide(VIEW, &guests).unwrap();
    for (space, _) in made {
        guests.close(space);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn fr48_a_page_taken_away_is_gone_for_a_thread_that_runs_meanwhile() {
    a_page_taken_away_is_gone(0);
}

#[test]
fn fr48_a_page_taken_away_is_gone_when_more_changes_wait_than_the_queue_holds() {
    a_page_taken_away_is_gone(600);
}
