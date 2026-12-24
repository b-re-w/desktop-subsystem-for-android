//! How many handles the kernel's process and a guest process hold, as the host counts them, does
//! not grow with what the guest does.
//!
//! The one test is alone in its program: other tests beside it would open handles of their own.
//! It needs the computer's hypervisor. Where that is off, it says so and passes without running.
#![cfg(all(windows, target_arch = "x86_64"))]

use dsx_kernel::spaces::{Left, Registers, Spaces, FLAGS, IP, REGISTERS};
use dsx_memory::{Access, Pool, PAGE, VIEW};
use dsx_process::guests::Guests;
use dsx_syscall::Compartment;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_dsx-process-host");
const CODE_AT: u64 = 0x40_0000;
const DATA_AT: u64 = 0x60_0000;
const QUEUE_PAGES: u64 = 2;
/// Where the code is in the kernel's memory, behind three queues.
const CODE: u64 = 3 * QUEUE_PAGES * PAGE;
const ROUNDS: u64 = 200;
const SOON: Duration = Duration::from_secs(10);

/// How many handles process `pid` has.
fn handles(pid: u32) -> u32 {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetProcessHandleCount, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let mut count = 0;
    // SAFETY: the process is asked for a number, which is written to this function's own; the
    // handle is closed once.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        assert!(!process.is_null(), "{}", std::io::Error::last_os_error());
        let told = GetProcessHandleCount(process, &mut count);
        CloseHandle(process);
        assert_ne!(told, 0);
    }
    count
}

/// How many handles process `pid` has once it has `wanted`, or after a while.
fn handles_come_to(pid: u32, wanted: u32) -> u32 {
    let until = Instant::now() + SOON;
    loop {
        let count = handles(pid);
        // The host ends a process, and lets go of what watched it, a moment after it is closed.
        if count == wanted || Instant::now() > until {
            return count;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Guest {
    pool: Arc<Pool>,
    guests: Guests,
}

impl Guest {
    /// A space whose queue is the one numbered `queue`, with the code in it.
    fn open(&self, queue: u64) -> u64 {
        let at = queue * QUEUE_PAGES * PAGE;
        let zeros = [0; (QUEUE_PAGES * PAGE) as usize];
        self.pool.write(at, &zeros).unwrap();
        let space = self.guests.open(at, QUEUE_PAGES).unwrap();
        self.guests
            .map(space, CODE_AT, 1, CODE, Access::READ_EXECUTE);
        space
    }

    /// Runs the thread from its code's beginning until it leaves it: it adds to its word.
    fn add(&self, thread: u64) -> Left {
        let mut registers: Registers = [0; REGISTERS];
        registers[IP] = CODE_AT;
        registers[FLAGS] = 0x202;
        self.guests
            .run(0, thread, &mut registers, true, &AtomicU64::new(0))
    }

    /// The process of `space` has the page at `at`, adds to it, shares it with a process forked
    /// from it, loses it, and goes on with another program in a space whose queue is `queue`.
    fn round(&self, (space, thread): (u64, u64), at: u64, queue: u64) -> (u64, u64) {
        (self.guests).map(space, DATA_AT, 1, at, Access::READ_WRITE);
        assert_eq!(self.add(thread), Left::Syscall);
        let forked = self.open(2);
        (self.guests).map(forked, DATA_AT, 1, at, Access::READ_WRITE);
        let child = self.guests.thread_open(forked).unwrap();
        assert_eq!(self.add(child), Left::Syscall);
        self.guests.close(forked, false);

        self.guests.unmap(space, DATA_AT, 1);
        assert!(matches!(self.add(thread), Left::Memory { .. }));
        let mut count = [0; 8];
        self.pool.read(at, &mut count).unwrap();
        assert_eq!(u64::from_le_bytes(count), 2, "each added once");

        let next = self.open(queue);
        self.guests.pass(space, next, thread);
        self.guests.close(space, false);
        // What it had for the old program is said in the new one's queue, and taken as its
        // thread runs again.
        for _ in 0..2 {
            assert!(matches!(self.add(thread), Left::Memory { .. }));
        }
        (next, thread)
    }
}

/// A process that maps, touches and unmaps a page, forks and takes a new program has as many
/// handles after 200 rounds as after the first, and so has the kernel's process. Every page is in
/// a piece of the kernel's memory of its own. Half of those pieces go back to the host as their
/// page is free, and the others stay, as pieces with something else in them do.
#[test]
fn nfr1_no_process_has_more_handles_after_many_rounds() {
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return;
    }
    // inc qword [DATA_AT]; syscall
    let code = [0x48, 0xFF, 0x04, 0x25, 0x00, 0x00, 0x60, 0x00, 0x0F, 0x05];
    // The first piece has the queues and the code. Two rounds come before the first count, so
    // both queues were used.
    let pieces = 1 + 2 + ROUNDS;
    let pool = Arc::new(Pool::create(pieces * VIEW).unwrap());
    pool.commit(0, CODE + PAGE).unwrap();
    // Those that stay are there from the start: the kernel's process has a handle of each piece
    // that exists.
    for piece in (1..pieces).filter(|piece| piece % 2 == 0) {
        pool.commit(piece * VIEW, PAGE).unwrap();
    }
    pool.write(CODE, &code).unwrap();
    let guests = Guests::new(HOST.into());
    guests.begin(&pool);
    let guest = Guest { pool, guests };
    let space = guest.open(0);
    let mut process = (space, guest.guests.thread_open(space).unwrap());
    let pid = guest.guests.host_ids()[&space];
    let own = std::process::id();

    let mut before = None;
    for piece in 1..pieces {
        let at = piece * VIEW;
        let goes = piece % 2 != 0;
        if goes {
            guest.pool.commit(at, PAGE).unwrap();
        }
        process = guest.round(process, at, piece % 2);
        if goes {
            let gone = guest.pool.give_back(at, VIEW).unwrap();
            assert_eq!(gone.len(), 1);
            guest.guests.pieces_gone(&gone);
        }
        if piece == 2 {
            // The process that was forked in the round before may still be ending.
            std::thread::sleep(Duration::from_secs(1));
            before = Some((handles(pid), handles(own)));
        }
    }
    assert_eq!(guest.guests.host_ids()[&process.0], pid, "the same process");
    let before = before.unwrap();
    let after = (
        handles_come_to(pid, before.0),
        handles_come_to(own, before.1),
    );
    assert_eq!(after, before, "the guest process's, and the kernel's");
    guest.guests.close(process.0, false);
}
