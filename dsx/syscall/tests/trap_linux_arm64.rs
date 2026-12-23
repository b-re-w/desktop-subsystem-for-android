//! What an ARM64 guest thread on Linux meets that an x86-64 one does not: a call whose first
//! argument looks to the host's kernel like a call to be made again, and single steps, which the
//! host process takes itself, as the host's kernel gives a program none.
//!
//! Each test runs in a child process of its own, since a seccomp filter cannot be taken off
//! again.
#![cfg(all(target_os = "linux", target_arch = "aarch64"))]

use dsx_syscall::aarch64::{FRAME_PC, FRAME_PSTATE, FRAME_SP};
use dsx_syscall::channel::{Call, Channel, Frame, Reply, Request, FRAME};
use dsx_syscall::pass::{List, DESCRIPTORS_LEN};
use dsx_syscall::trap::{self, After, Memory, Setup};

/// The host process's own pages in these tests: the test program and its libraries are there.
const HOST: std::ops::Range<u64> = 0x4000_0000_0000..1 << 48;
const THREAD_HOST_AT: u64 = 0x3900_0000;
const CODE_AT: u64 = 0x1000_0000;
const STACK_AT: u64 = 0x2000_0000;

const GETPID: u32 = 172;
const EXIT: u32 = 93;
/// PSTATE.SS: the kernel asks for one instruction.
const STEP: u64 = 1 << 21;
/// The class of an exception for a step a program took, in its syndrome.
const EC_STEP: u64 = 0x32;

const SVC: u32 = 0xd400_0001;

/// `movz x<register>, #<value>`
const fn put(register: u32, value: u32) -> u32 {
    0xd280_0000 | value << 5 | register
}

struct NoMemory;

impl Memory for NoMemory {
    fn apply(&self) -> bool {
        true
    }
    fn renew(&self, _changes_at: u64, _changes_pages: u64) -> bool {
        true
    }
    fn word(&self, _address: u64, _op: u32, _operand: u32, _expected: u32) -> Option<u32> {
        None
    }
    fn make_way(&self, _address: u64, _len: u64) -> bool {
        true
    }
    fn may_write(&self, _address: u64, _len: u64) -> bool {
        true
    }
    fn read_kernel(&self, _at: u64, _bytes: &mut [u8]) -> bool {
        false
    }
    fn write_kernel(&self, _at: u64, _bytes: &[u8]) -> bool {
        false
    }
}

static NO_MEMORY: NoMemory = NoMemory;

fn map_at(at: u64, len: usize, protection: libc::c_int) -> *mut u8 {
    // SAFETY: a new private mapping where nothing is.
    let mapped = unsafe {
        libc::mmap(
            at as *mut libc::c_void,
            len,
            protection,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
            -1,
            0,
        )
    };
    assert_eq!(mapped as u64, at);
    mapped.cast()
}

/// Runs `code` as a guest thread's that starts with `state` as its PSTATE, in a child process,
/// with `kernel` as the guest's kernel, which gets the other end of the thread's channel once it
/// answered the thread's start. What fails there fails here.
fn guest(code: &[u32], state: u64, kernel: impl FnOnce(&Channel) + Send + 'static) {
    // SAFETY: the child only runs this function's code and ends without returning into the test
    // runner.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid != 0 {
        let mut status = 0;
        // SAFETY: `pid` is this process's child.
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert_eq!(status, 0, "the child ended with {status:#x}");
        return;
    }
    // A child that hangs ends by the alarm's default action.
    // SAFETY: plain value.
    unsafe { libc::alarm(30) };
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let rw = libc::PROT_READ | libc::PROT_WRITE;
        let place = map_at(CODE_AT, 4096, rw);
        // SAFETY: the page is the child's own and large enough; it is run only once it is no
        // more written.
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr().cast(), place, std::mem::size_of_val(code));
            let run = libc::PROT_READ | libc::PROT_EXEC;
            assert_eq!(libc::mprotect(place.cast(), 4096, run), 0);
        }
        map_at(STACK_AT, 4096, rw);
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096), rw);
        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: a new descriptor of the channel's file, which the kernel's end owns.
        let theirs = unsafe {
            let file = libc::fcntl(channel.handles()[0] as i32, libc::F_DUPFD_CLOEXEC, 100);
            Channel::open([file as usize, usize::MAX, usize::MAX], Channel::SPIN).unwrap()
        };
        trap::prepare(Setup {
            list: List::first(),
            host: HOST,
            descriptors: table,
            socket: -1,
            memory: &NO_MEMORY,
            report: 2,
        })
        .unwrap();
        let kernel = std::thread::spawn(move || {
            assert!(matches!(theirs.next(), Some(Request::Start { .. })));
            let mut frame: Frame = [0; FRAME];
            frame[FRAME_SP] = STACK_AT + 4096;
            frame[FRAME_PC] = CODE_AT;
            frame[FRAME_PSTATE] = state;
            theirs.reply(Reply::SetFrame(frame));
            kernel(&theirs);
        });
        assert_eq!(trap::enter(channel, THREAD_HOST_AT), After::End);
        kernel.join().unwrap();
    }))
    .is_ok();
    // SAFETY: the child ends here.
    unsafe { libc::_exit(if ran { 0 } else { 1 }) };
}

/// The next call the thread makes, which it must make.
fn call(kernel: &Channel) -> Call {
    match kernel.next() {
        Some(Request::Syscall(call)) => call,
        other => panic!("the thread said {other:?}, not a call"),
    }
}

#[test]
fn fr49_a_first_argument_that_reads_as_a_call_to_make_again_reaches_the_kernel_whole() {
    // -ERESTARTSYS, -ERESTARTNOINTR, -ERESTARTNOHAND and -ERESTART_RESTARTBLOCK, as a program's
    // own first argument, and the same with other bits above the lower half.
    let looks: Vec<u64> = [512i64, 513, 514, 516]
        .iter()
        .flat_map(|code| [-code as u64, 0x7_0000_0000 | -code as u64 & 0xffff_ffff])
        .collect();
    // x20 is what the guest's kernel says the next argument is.
    // mov x0, x20; mov x8, getpid; svc; mov x20, x0; b back
    let code = [0xaa14_03e0, put(8, GETPID), SVC, 0xaa00_03f4, 0x17ff_fffc];
    guest(&code, 0, move |kernel| {
        assert_eq!(call(kernel).arguments[0], 0);
        for look in looks {
            kernel.reply(Reply::Return(look));
            let made = call(kernel);
            assert_eq!(made.number, u64::from(GETPID));
            assert_eq!(made.arguments[0], look, "the argument came as another");
            assert_eq!(made.next, CODE_AT + 12, "the call was to be made again");
        }
        kernel.reply(Reply::End);
    });
}

#[test]
fn fr49_a_step_runs_one_instruction_wherever_it_is_and_whatever_it_is() {
    let code = [
        put(1, 7),    // 0: mov x1, #7
        0x1000_0082,  // 4: adr x2, 20
        0x9400_0003,  // 8: bl 20
        0,            // 12: never run
        0,            // 16
        0xf940_0043,  // 20: ldr x3, [x2]
        0xf100_1c3f,  // 24: cmp x1, #7
        0x5400_0040,  // 28: b.eq 36
        0,            // 32
        put(8, EXIT), // 36: mov x8, #93
        SVC,          // 40
    ];
    guest(&code, STEP, |kernel| {
        let after = [4, 8, 20, 24, 28, 36, 40];
        for at in after {
            let Some(Request::Exception { syndrome, .. }) = kernel.next() else {
                panic!("the thread did not stop after one instruction, at {at}");
            };
            assert_eq!(syndrome >> 26, EC_STEP);
            kernel.reply(Reply::WantFrame);
            let Some(Request::Frame(mut frame)) = kernel.next() else {
                panic!("the thread gave no frame");
            };
            assert_eq!(frame[FRAME_PC], CODE_AT + at, "it stopped elsewhere");
            match at {
                4 => assert_eq!(frame[1], 7),
                8 => assert_eq!(frame[2], CODE_AT + 20),
                20 => assert_eq!(frame[30], CODE_AT + 12, "the place to return to"),
                24 => assert_eq!(frame[3], 0xf100_1c3f_f940_0043, "what the code read"),
                _ => {}
            }
            frame[FRAME_PSTATE] |= STEP;
            kernel.reply(Reply::SetFrame(frame));
        }
        let made = call(kernel);
        assert_eq!((made.number, made.next), (u64::from(EXIT), CODE_AT + 44));
        kernel.reply(Reply::End);
    });
}
