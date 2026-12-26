//! A guest thread for the tests of how a guest process ends, with the test in the kernel's place.
#![allow(dead_code)]

use dsx_kernel::spaces::{Entrance, KernelPlace, Left, Registers, Spaces, FLAGS, IP, REGISTERS};
use dsx_memory::{Access, Pool, PAGE, VIEW};
use dsx_process::guests::Guests;
use dsx_syscall::Compartment;
use std::sync::atomic::AtomicU64;
use std::sync::{mpsc, Arc};
use std::time::Duration;

const HOST: &str = env!("CARGO_BIN_EXE_dsx-process-host");
const CODE_AT: u64 = 0x40_0000;

/// A guest thread that never comes out of the kernel's code by itself, or, `at_home`, never out of its
/// program's.
pub struct Spins {
    pub pool: Arc<Pool>,
    pub guests: Guests,
    pub space: u64,
    thread: u64,
    /// The word that says where the thread is, and how often its code went round.
    pub door: u64,
    pub rounds: u64,
}

impl Spins {
    /// `None` where no compartment has the kernel's code.
    pub fn start(at_home: bool) -> Option<Self> {
        if !Compartment::available() {
            eprintln!("skipped: this computer's hypervisor is off");
            return None;
        }
        const HOME: u64 = 0x50_0000;
        let (code, data) = (VIEW, 2 * VIEW);
        let (door, rounds) = (data + 0x3000, data + 0x4000);
        let pool = Arc::new(Pool::create(3 * VIEW).unwrap());
        pool.commit(0, 3 * VIEW).unwrap();
        let base = pool.address(0) as u64;
        // mov rdx, counts; again: inc qword [rdx]; jmp again
        let round = |counts: u64| {
            let mut round = vec![0x48, 0xBA];
            round.extend(counts.to_le_bytes());
            round.extend([0x48, 0xFF, 0x02, 0xEB, 0xFB]);
            round
        };
        pool.write(code, &round(base + rounds)).unwrap();
        // syscall
        let program = if at_home {
            round(HOME)
        } else {
            vec![0x0F, 0x05]
        };
        pool.write(2 * PAGE, &program).unwrap();
        let guests = Guests::new(HOST.into());
        guests.begin(&pool);
        assert!(guests.kernel_inside(&KernelPlace {
            base,
            len: pool.inside_len(),
            code: code..code + PAGE,
            constants: 0..0,
        }));
        let space = guests.open(0, 2).unwrap();
        guests.map(space, CODE_AT, 1, 2 * PAGE, Access::READ_EXECUTE);
        if at_home {
            guests.map(space, HOME, 1, rounds, Access::READ_WRITE);
        }
        let thread = guests.thread_open(space).unwrap();
        let entrance = Entrance {
            stack: base + data + 0x2008,
            door: base + door,
            enter: base + code,
        };
        if !guests.enters(thread, entrance) {
            eprintln!("skipped: this processor has too few addresses");
            guests.close(space, false);
            return None;
        }
        Some(Self {
            pool,
            guests,
            space,
            thread,
            door,
            rounds,
        })
    }

    pub fn word(&self, at: u64) -> u64 {
        let mut bytes = [0; 8];
        self.pool.read(at, &mut bytes).unwrap();
        u64::from_le_bytes(bytes)
    }

    /// Runs the thread until it leaves its code, with `meanwhile` once its code goes round.
    pub fn runs(&self, meanwhile: impl FnOnce(u32)) -> Left {
        std::thread::scope(|scope| {
            let runs = scope.spawn(|| {
                let mut registers: Registers = [0; REGISTERS];
                (registers[IP], registers[FLAGS]) = (CODE_AT, 0x202);
                let nothing = AtomicU64::new(0);
                self.guests
                    .run(1, self.thread, &mut registers, true, &nothing)
            });
            let began = std::time::Instant::now();
            while self.word(self.rounds) == 0 && began.elapsed() < Duration::from_secs(10) {
                std::thread::yield_now();
            }
            assert_ne!(self.word(self.rounds), 0, "its code does not run");
            let process = self.guests.host_ids()[&self.space];
            meanwhile(process);
            runs.join().unwrap()
        })
    }

    /// Waits for the kernel's side to hear that the process is gone, which `began` before told.
    pub fn hears_gone(&self, told: &mpsc::Receiver<()>) {
        told.recv_timeout(Duration::from_secs(10))
            .expect("nobody told that the process is gone");
        let mut gone = [0; 4];
        assert_eq!(self.guests.gone(&mut gone), 1);
        assert_eq!(gone[0], self.space);
        assert_eq!(self.guests.gone(&mut gone), 0);
    }
}
