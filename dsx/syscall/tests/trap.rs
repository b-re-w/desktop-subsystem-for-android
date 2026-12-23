//! A guest thread on Linux: its passed calls run on the host's kernel without leaving the thread,
//! and every other call reaches the guest's kernel over its channel, which answers.
//!
//! Each test runs in a child process of its own, since a seccomp filter cannot be taken off
//! again. The child's own code sits where a host process's does, and the guest's code is put
//! low, where a guest's is.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use dsx_syscall::channel::{Call, Channel, Frame, Reply, Request, FRAME, NARROWED};
use dsx_syscall::pass::{self, Descriptors, List, Narrowed, Processor, DESCRIPTORS_LEN, READ};
use dsx_syscall::trap::{self, Memory, Setup};
use dsx_syscall::x86_64::{FRAME_FS_BASE, FRAME_RFLAGS, FRAME_RIP};

/// The host process's own pages in these tests: the test program and its libraries are there,
/// and the guest's code below. In a guest process the guest's kernel sets far fewer aside.
const HOST: std::ops::Range<u64> = 0x4000_0000_0000..0x8000_0000_0000;
/// Where the guest's kernel set aside the host's pages for the guest thread's handler.
const THREAD_HOST_AT: u64 = 0x3900_0000;
const CODE_AT: u64 = 0x1000_0000;
const STACK_AT: u64 = 0x2000_0000;
const STACK_LEN: usize = 64 << 10;

const READ_CALL: u64 = 0;
const GETPID: u64 = 39;
const EXIT: u64 = 60;
const CLOCK_GETTIME: u64 = 228;

/// A test's guest process keeps no memory of its own for the kernel: nothing to follow.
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
    fn code(&self, address: u64) -> Option<[u8; 2]> {
        // The guest has one page of code, and nothing where it has not been yet.
        (CODE_AT..CODE_AT + 4095)
            .contains(&address)
            // SAFETY: the test mapped the page before the thread ran.
            .then(|| unsafe { (address as *const [u8; 2]).read_unaligned() })
    }
    fn read_kernel(&self, _at: u64, _bytes: &mut [u8]) -> bool {
        false
    }
    fn write_kernel(&self, _at: u64, _bytes: &[u8]) -> bool {
        false
    }
}

static NO_MEMORY: NoMemory = NoMemory;

/// Words a child writes and its parent reads once it ended.
struct Shared(*mut u64);

impl Shared {
    fn new() -> Self {
        // SAFETY: a new shared mapping that the child inherits.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                4096,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(at, libc::MAP_FAILED);
        Self(at.cast())
    }

    fn get(&self, index: usize) -> u64 {
        // SAFETY: the page is 512 words, mapped while `self` lives.
        unsafe { self.0.add(index).read_volatile() }
    }

    fn set(&self, index: usize, value: u64) {
        // SAFETY: as above.
        unsafe { self.0.add(index).write_volatile(value) }
    }
}

/// Runs `child` in a child process and returns its exit status: 0 when it ran to its end.
fn in_child(child: impl FnOnce()) -> i32 {
    // SAFETY: the child runs only `child` and then ends without returning into the test runner.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        // A child that hangs ends by the alarm's default action.
        // SAFETY: plain value.
        unsafe { libc::alarm(30) };
        // A failure ends the child, never the test runner it is a copy of.
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(child)).is_ok();
        // SAFETY: the child ends here.
        unsafe { libc::_exit(if ran { 0 } else { 1 }) };
    }
    let mut status = 0;
    // SAFETY: `pid` is this process's child.
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else {
        -libc::WTERMSIG(status)
    }
}

/// Maps `len` bytes at exactly `at`, for the guest's code or its stack.
fn map_at(at: u64, len: usize, execute: bool) -> *mut u8 {
    let protection = libc::PROT_READ | libc::PROT_WRITE | if execute { libc::PROT_EXEC } else { 0 };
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

/// x86-64 code that makes one call with three arguments, as a C function with the call's
/// arguments: `mov r10, rcx; mov eax, number; syscall; ret`.
fn one_call(number: u32) -> Vec<u8> {
    let mut code = vec![0x49, 0x89, 0xca, 0xb8];
    code.extend_from_slice(&number.to_le_bytes());
    code.extend_from_slice(&[0x0f, 0x05, 0xc3]);
    code
}

#[test]
fn fr49_a_passed_call_runs_on_the_host_and_any_other_raises_sigsys() {
    let shared = Shared::new();
    let status = in_child(|| {
        static TRAPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        extern "C" fn on_sigsys(_: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
            // SAFETY: the handler's own siginfo and frame; the number follows the call's address.
            unsafe {
                let number = info.cast::<u8>().add(24).cast::<i32>().read();
                TRAPPED.store(number as u64 + 1, std::sync::atomic::Ordering::SeqCst);
                let context = &mut *context.cast::<libc::ucontext_t>();
                context.uc_mcontext.gregs[libc::REG_RAX as usize] = 0x7eed;
            }
        }
        // SAFETY: a zeroed sigaction with a handler and SA_SIGINFO is whole.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_sigsys as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO;
            libc::sigaction(libc::SIGSYS, &action, std::ptr::null_mut());
        }
        let code = map_at(CODE_AT, 4096, true);
        let calls = [CLOCK_GETTIME, GETPID];
        for (index, number) in calls.iter().enumerate() {
            let bytes = one_call(*number as u32);
            // SAFETY: the page is the child's own and large enough.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), code.add(index * 64), bytes.len())
            };
        }
        let program = pass::filter(&List::first(), Processor::X86_64, &HOST).unwrap();
        pass::install(&program, false).unwrap();
        type Guest = extern "C" fn(u64, u64, u64, u64) -> u64;
        // SAFETY: the page holds the code written above.
        let clock: Guest = unsafe { std::mem::transmute(CODE_AT as usize) };
        // SAFETY: as above.
        let getpid: Guest = unsafe { std::mem::transmute(CODE_AT as usize + 64) };
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // The monotonic clock passes: the host's kernel answers, and no SIGSYS is raised.
        shared.set(0, clock(1, std::ptr::from_mut(&mut time) as u64, 0, 0));
        shared.set(1, TRAPPED.load(std::sync::atomic::Ordering::SeqCst));
        shared.set(2, time.tv_sec as u64 + time.tv_nsec as u64);
        // The process's processor time is the guest's: SIGSYS, and the handler's answer is the
        // call's result.
        shared.set(3, clock(2, std::ptr::from_mut(&mut time) as u64, 0, 0));
        shared.set(4, TRAPPED.load(std::sync::atomic::Ordering::SeqCst));
        shared.set(5, getpid(0, 0, 0, 0));
        shared.set(6, TRAPPED.load(std::sync::atomic::Ordering::SeqCst));
        // The host process's own code makes any call it likes.
        // SAFETY: plain call.
        shared.set(7, unsafe { libc::getpid() } as u64);
    });
    assert_eq!(status, 0);
    assert_eq!(shared.get(0), 0, "the passed call failed");
    assert_eq!(shared.get(1), 0, "the passed call raised SIGSYS");
    assert_ne!(shared.get(2), 0, "the host's clock was not read");
    assert_eq!(shared.get(3), 0x7eed);
    assert_eq!(shared.get(4), CLOCK_GETTIME + 1);
    assert_eq!(shared.get(5), 0x7eed);
    assert_eq!(shared.get(6), GETPID + 1);
    assert_ne!(shared.get(7), 0x7eed);
}

/// The guest's code of the whole exchange: a read of a passed descriptor, getpid, the same read
/// once more, then exit. Each result goes in a word from `rbx` on.
fn exchange_code(buffer: u64) -> Vec<u8> {
    let mut code = Vec::new();
    let read = |code: &mut Vec<u8>| {
        code.extend_from_slice(&[0xbf, 5, 0, 0, 0]); // mov edi, 5
        code.extend_from_slice(&[0x48, 0xbe]); // mov rsi, buffer
        code.extend_from_slice(&buffer.to_le_bytes());
        code.extend_from_slice(&[0xba, 1, 0, 0, 0]); // mov edx, 1
        code.extend_from_slice(&[0xb8, 0, 0, 0, 0]); // mov eax, 0 (read)
        code.extend_from_slice(&[0x0f, 0x05]); // syscall
    };
    read(&mut code);
    code.extend_from_slice(&[0x48, 0x89, 0x03]); // mov [rbx], rax
    code.extend_from_slice(&[0xb8, GETPID as u8, 0, 0, 0]);
    code.extend_from_slice(&[0x0f, 0x05]);
    code.extend_from_slice(&[0x48, 0x89, 0x43, 0x08]); // mov [rbx+8], rax
    read(&mut code);
    code.extend_from_slice(&[0x48, 0x89, 0x43, 0x10]); // mov [rbx+16], rax
    code.extend_from_slice(&[0xb8, EXIT as u8, 0, 0, 0]);
    code.extend_from_slice(&[0x31, 0xff]); // xor edi, edi
    code.extend_from_slice(&[0x0f, 0x05]);
    code.extend_from_slice(&[0x0f, 0x0b]); // ud2: never reached
    code
}

/// Sends `descriptor` over `socket` with SCM_RIGHTS, as the kernel's process gives a guest
/// process a host descriptor.
fn send_descriptor(socket: i32, descriptor: i32) {
    let mut byte = 0u8;
    let mut io = libc::iovec {
        iov_base: std::ptr::from_mut(&mut byte).cast(),
        iov_len: 1,
    };
    let mut control = [0u64; 4];
    // SAFETY: a zeroed msghdr is valid; its buffers are this frame's.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut io;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(4) as usize;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(4) as usize;
        libc::CMSG_DATA(header)
            .cast::<i32>()
            .write_unaligned(descriptor);
        assert_eq!(libc::sendmsg(socket, &message, 0), 1);
    }
}

#[test]
fn fr49_a_guest_thread_reaches_the_guest_kernel_and_its_passed_reads_do_not() {
    let shared = Shared::new();
    let status = in_child(|| {
        // What the test opens for itself gets none of the guest's numbers: one of them at 9 would
        // be replaced there, and closed there when it is done with.
        for number in 3..=9 {
            // SAFETY: a plain call on the child's own descriptors.
            assert_eq!(unsafe { libc::dup2(2, number) }, number);
        }
        // A pipe with two bytes, its reading end at the guest's descriptor 5.
        let mut pipe = [0; 2];
        // SAFETY: plain calls on the child's own descriptors.
        unsafe {
            assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
            assert_eq!(libc::write(pipe[1], b"xy".as_ptr().cast(), 2), 2);
            assert_eq!(libc::dup2(pipe[0], 5), 5);
        }
        let mut sockets = [0; 2];
        // SAFETY: as above.
        unsafe {
            assert_eq!(
                libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, sockets.as_mut_ptr()),
                0
            );
        }
        // The table the kernel's process writes: descriptor 5 is passed for reading.
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096), false);
        // SAFETY: the mapping is the table's, aligned and long enough.
        let descriptors = unsafe { Descriptors::at(table) };
        descriptors.set(5, READ);

        let code = map_at(CODE_AT, 4096, true);
        let buffer = CODE_AT + 2048;
        let bytes = exchange_code(buffer);
        // SAFETY: the page is the child's own and large enough.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code, bytes.len()) };
        map_at(STACK_AT, STACK_LEN, false);
        let results = map_at(0x3800_0000, 4096, false).cast::<u64>();

        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: a new descriptor of the channel's file, which the kernel's end owns. The
        // kernel's end stands for the kernel's process, so its descriptor is none of the guest's
        // numbers: well above 9, where the guest's kernel puts a descriptor of its own.
        let kernel = unsafe {
            let file = libc::fcntl(channel.handles()[0] as i32, libc::F_DUPFD_CLOEXEC, 100);
            assert!(file >= 100);
            Channel::open([file as usize, usize::MAX, usize::MAX], Channel::SPIN).unwrap()
        };
        // SAFETY: the child's own, free now for the descriptor the guest's kernel puts there.
        assert_eq!(unsafe { libc::close(9) }, 0);
        trap::prepare(Setup {
            list: List::first(),
            host: HOST,
            descriptors: table,
            socket: sockets[0],
            report: 2,
            memory: &NO_MEMORY,
        })
        .unwrap();

        let kernel_socket = sockets[1];
        let results_at = results as u64;
        let writer = pipe[1];
        let kernel = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut done = Vec::new();
            loop {
                match kernel.next() {
                    Some(Request::Start { .. }) => {
                        let mut frame: Frame = [0; FRAME];
                        // rbx: where the results go.
                        frame[3] = results_at;
                        frame[4] = STACK_AT + STACK_LEN as u64;
                        frame[FRAME_RIP] = CODE_AT;
                        frame[FRAME_RFLAGS] = 0x202;
                        frame[FRAME_FS_BASE] = 0;
                        kernel.reply(Reply::SetFrame(frame));
                    }
                    Some(Request::Syscall(Call { number, .. })) => {
                        seen.push(number);
                        match number {
                            GETPID => {
                                // The guest's kernel passes a descriptor of its own at 9, and from
                                // now on takes this thread's reads itself.
                                // SAFETY: the child's own descriptor.
                                send_descriptor(kernel_socket, unsafe { libc::dup(writer) });
                                kernel.reply(Reply::TakeDescriptor { number: 9 });
                                let Some(Request::Done(taken)) = kernel.next() else {
                                    panic!("no answer to the descriptor");
                                };
                                done.push(taken);
                                let mut narrowed = Narrowed::NONE;
                                narrowed.add(READ_CALL);
                                let (calls, _) = narrowed.words();
                                assert_eq!(calls.len(), NARROWED);
                                kernel.reply(Reply::Narrow {
                                    calls,
                                    all: false,
                                    monotonic: false,
                                    all_threads: false,
                                });
                                let Some(Request::Done(narrow)) = kernel.next() else {
                                    panic!("no answer to the narrowing");
                                };
                                done.push(narrow);
                                kernel.reply(Reply::Return(4242));
                            }
                            READ_CALL => kernel.reply(Reply::Return(77)),
                            EXIT => kernel.reply(Reply::End),
                            _ => kernel.reply(Reply::Return((-38i64) as u64)),
                        }
                    }
                    Some(other) => panic!("the guest thread said {other:?}"),
                    None => break,
                }
                if seen.last() == Some(&EXIT) {
                    break;
                }
            }
            (seen, done)
        });

        let after = trap::enter(channel, THREAD_HOST_AT);
        let (seen, done) = kernel.join().unwrap();
        // SAFETY: the results page is the child's own; the guest thread is done with it.
        let written: [u64; 3] = unsafe { std::array::from_fn(|index| results.add(index).read()) };
        shared.set(0, written[0]);
        shared.set(1, written[1]);
        shared.set(2, written[2]);
        shared.set(3, (after == trap::After::End) as u64);
        shared.set(4, seen.len() as u64);
        for (index, number) in seen.iter().enumerate().take(8) {
            shared.set(5 + index, *number);
        }
        shared.set(13, done.first().copied().unwrap_or(u64::MAX));
        shared.set(14, done.get(1).copied().unwrap_or(u64::MAX));
        // SAFETY: plain call on the child's own descriptor table.
        shared.set(15, (unsafe { libc::fcntl(9, libc::F_GETFD) } >= 0) as u64);
        // SAFETY: the buffer is in the guest's page, which the child maps.
        shared.set(16, u64::from(unsafe { *(buffer as *const u8) }));
    });
    assert_eq!(status, 0, "the child did not run to its end");
    // The first read was the host's: one byte, and the guest's kernel never saw it.
    assert_eq!(shared.get(0), 1);
    assert_eq!(shared.get(16), u64::from(b'x'));
    // getpid was the guest kernel's answer.
    assert_eq!(shared.get(1), 4242);
    // After the narrowing the same read went to the guest's kernel.
    assert_eq!(shared.get(2), 77);
    assert_eq!(shared.get(3), 1, "the thread did not end where it entered");
    assert_eq!(shared.get(4), 3);
    assert_eq!(
        [shared.get(5), shared.get(6), shared.get(7)],
        [GETPID, READ_CALL, EXIT]
    );
    assert_eq!(shared.get(13), 0, "the descriptor was not taken");
    assert_eq!(shared.get(14), 0, "the filter was not added");
    assert_eq!(shared.get(15), 1, "the descriptor is not at 9");
}

/// The time on the host's monotonic clock `later` nanoseconds from now, in seconds and
/// nanoseconds.
fn monotonic(later: u64) -> [u64; 2] {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the call fills the structure.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    let nanoseconds = now.tv_nsec as u64 + later;
    [
        now.tv_sec as u64 + nanoseconds / 1_000_000_000,
        nanoseconds % 1_000_000_000,
    ]
}

#[test]
fn fr49_a_futex_call_the_guest_kernel_took_waits_in_the_hosts_queue_and_a_stop_ends_it() {
    const FUTEX: u64 = 202;
    const WAIT_BITSET: u64 = 9;
    const LATER: u64 = 3_600_000_000_000;
    const ROUNDS: usize = 200;
    let failed = |error: i32| (-i64::from(error)) as u64;
    let shared = Shared::new();
    let status = in_child(|| {
        let code = map_at(CODE_AT, 4096, true);
        // mov eax, getpid; syscall; mov eax, exit; syscall; ud2
        let bytes = [
            &[0xb8, GETPID as u8, 0, 0, 0, 0x0f, 0x05][..],
            &[0xb8, EXIT as u8, 0, 0, 0, 0x0f, 0x05, 0x0f, 0x0b][..],
        ]
        .concat();
        // SAFETY: the page is the child's own and large enough.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code, bytes.len()) };
        map_at(STACK_AT, STACK_LEN, false);
        // The word nobody ever changes from 0.
        let word = map_at(0x3800_0000, 4096, false) as u64;
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096), false);
        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: a new descriptor of the channel's file, which the kernel's end owns.
        let kernel = unsafe {
            let file = libc::fcntl(channel.handles()[0] as i32, libc::F_DUPFD_CLOEXEC, 100);
            assert!(file >= 100);
            Channel::open([file as usize, usize::MAX, usize::MAX], Channel::SPIN).unwrap()
        };
        trap::prepare(Setup {
            list: List::first(),
            host: HOST,
            descriptors: table,
            socket: -1,
            report: 2,
            memory: &NO_MEMORY,
        })
        .unwrap();
        let shared = shared.0 as u64;
        let kernel = std::thread::spawn(move || {
            let shared = Shared(shared as *mut u64);
            let Some(Request::Start { place }) = kernel.next() else {
                panic!("the thread did not start");
            };
            let mut frame: Frame = [0; FRAME];
            frame[4] = STACK_AT + STACK_LEN as u64;
            frame[FRAME_RIP] = CODE_AT;
            frame[FRAME_RFLAGS] = 0x202;
            kernel.reply(Reply::SetFrame(frame));
            let Some(Request::Syscall(Call { number: GETPID, .. })) = kernel.next() else {
                panic!("the thread made no call");
            };
            let wait = |value: u64, until: [u64; 2]| Reply::Wait {
                call: Call {
                    number: FUTEX,
                    arguments: [word, WAIT_BITSET, value, 0, 0, u64::from(u32::MAX)],
                    next: 0,
                },
                place: 3,
                until,
            };
            let done = || match kernel.next() {
                Some(Request::Done(result)) => result,
                other => panic!("the thread said {other:?} of its wait"),
            };
            // The word holds something else, and the time comes.
            kernel.reply(wait(1, monotonic(LATER)));
            shared.set(0, done());
            kernel.reply(wait(0, monotonic(1_000_000)));
            shared.set(1, done());
            // A stop finds the thread before its wait, in it, or on the way back: it ends every
            // one, at whichever moment it comes.
            for round in 0..ROUNDS {
                kernel.reply(wait(0, monotonic(LATER)));
                for _ in 0..round * 50 {
                    std::hint::spin_loop();
                }
                // SAFETY: plain values: the guest thread, which the channel keeps.
                unsafe {
                    libc::syscall(libc::SYS_tgkill, libc::getpid(), place, trap::kick_signal())
                };
                shared.set(2, shared.get(2) + u64::from(done() == failed(libc::EINTR)));
            }
            // A wake of another thread's, made as a passed call is, finds it.
            kernel.reply(wait(0, monotonic(LATER)));
            // SAFETY: a wake changes no memory.
            while unsafe { libc::syscall(libc::SYS_futex, word, libc::FUTEX_WAKE, 1) } != 1 {
                std::thread::yield_now();
            }
            shared.set(3, done());
            kernel.reply(Reply::Return(1));
            loop {
                match kernel.next() {
                    Some(Request::Syscall(Call { number: EXIT, .. })) => break,
                    // A stop that came as a wait was over anyway.
                    Some(Request::Stopped) => kernel.reply(Reply::Resume),
                    other => panic!("the thread said {other:?} at its end"),
                }
            }
            kernel.reply(Reply::End);
            shared.set(4, 1);
        });
        let after = trap::enter(channel, THREAD_HOST_AT);
        kernel.join().unwrap();
        assert_eq!(after, trap::After::End);
    });
    assert_eq!(status, 0, "the child did not run to its end");
    assert_eq!(shared.get(0), failed(libc::EAGAIN));
    assert_eq!(shared.get(1), failed(libc::ETIMEDOUT));
    assert_eq!(shared.get(2), ROUNDS as u64, "waits that a stop ended");
    assert_eq!(shared.get(3), 0, "the wake did not find the thread");
    assert_eq!(shared.get(4), 1);
}

#[test]
fn fr49_a_kick_before_a_thread_has_its_code_takes_it_to_the_kernel() {
    let shared = Shared::new();
    let status = in_child(|| {
        // Where the thread is to run, and nothing is: its page comes with its first instruction.
        const NOWHERE: u64 = CODE_AT + 0x1_0000;
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096), false);
        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: a new descriptor of the channel's file, which the kernel's end owns.
        let kernel = unsafe {
            let file = libc::fcntl(channel.handles()[0] as i32, libc::F_DUPFD_CLOEXEC, 100);
            assert!(file >= 100);
            Channel::open([file as usize, usize::MAX, usize::MAX], Channel::SPIN).unwrap()
        };
        trap::prepare(Setup {
            list: List::first(),
            host: HOST,
            descriptors: table,
            socket: -1,
            report: 2,
            memory: &NO_MEMORY,
        })
        .unwrap();
        let kernel = std::thread::spawn(move || {
            let Some(Request::Start { place }) = kernel.next() else {
                panic!("the thread did not start");
            };
            // The thread is in its handler, which holds the signal off until it goes to its code.
            // SAFETY: plain values; the thread is this process's.
            let sent = unsafe {
                libc::syscall(
                    libc::SYS_tgkill,
                    libc::getpid(),
                    place as libc::pid_t,
                    trap::kick_signal(),
                )
            };
            assert_eq!(sent, 0);
            let mut frame: Frame = [0; FRAME];
            frame[FRAME_RIP] = NOWHERE;
            frame[FRAME_RFLAGS] = 0x202;
            kernel.reply(Reply::SetFrame(frame));
            let said = kernel.next();
            kernel.reply(Reply::End);
            said
        });
        let after = trap::enter(channel, THREAD_HOST_AT);
        let said = kernel.join().unwrap();
        shared.set(0, (said == Some(Request::Stopped)) as u64);
        shared.set(1, (after == trap::After::End) as u64);
    });
    assert_eq!(status, 0, "the process did not live through the kick");
    assert_eq!(shared.get(0), 1, "the kernel did not hear that it stopped");
    assert_eq!(shared.get(1), 1, "the thread did not end where it entered");
}

/// Memory whose changes cannot be applied without a fault, as with a mistake of the host's code.
struct Faults;

/// Where [`Faults`] reads, and nothing is.
const NOTHING_AT: u64 = 0x1238;

impl Memory for Faults {
    fn apply(&self) -> bool {
        // SAFETY: none: the read faults, which is what the test is about.
        unsafe { (NOTHING_AT as *const u8).read_volatile() == 0 }
    }
    fn renew(&self, _changes_at: u64, _changes_pages: u64) -> bool {
        false
    }
    fn word(&self, _address: u64, _op: u32, _operand: u32, _expected: u32) -> Option<u32> {
        None
    }
    fn code(&self, _address: u64) -> Option<[u8; 2]> {
        None
    }
    fn read_kernel(&self, _at: u64, _bytes: &mut [u8]) -> bool {
        false
    }
    fn write_kernel(&self, _at: u64, _bytes: &[u8]) -> bool {
        false
    }
}

static FAULTS: Faults = Faults;

#[test]
fn nfr5_a_fault_in_the_handler_says_where_it_was() {
    let mut pipe = [0i32; 2];
    // SAFETY: `pipe` is two descriptors of this frame's.
    assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
    let [read, write] = pipe;
    let status = in_child(|| {
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096), false);
        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: a new descriptor of the channel's file, which the kernel's end owns.
        let kernel = unsafe {
            let file = libc::fcntl(channel.handles()[0] as i32, libc::F_DUPFD_CLOEXEC, 100);
            assert!(file >= 100);
            Channel::open([file as usize, usize::MAX, usize::MAX], Channel::SPIN).unwrap()
        };
        trap::prepare(Setup {
            list: List::first(),
            host: HOST,
            descriptors: table,
            socket: -1,
            report: write,
            memory: &FAULTS,
        })
        .unwrap();
        std::thread::spawn(move || {
            kernel.next();
            kernel.reply(Reply::Resume);
            kernel.next()
        });
        trap::enter(channel, THREAD_HOST_AT);
    });
    let mut said = [0u8; 512];
    // SAFETY: the descriptors are this test's, and `said` takes as many bytes as asked for.
    let got = unsafe {
        libc::close(write);
        let got = libc::read(read, said.as_mut_ptr().cast(), said.len());
        libc::close(read);
        got
    };
    let said = String::from_utf8_lossy(&said[..usize::try_from(got).unwrap()]);
    assert_eq!(status, 125, "{said}");
    assert!(said.contains("signal 11"), "{said}");
    assert!(
        said.contains(&format!("for address {NOTHING_AT:#x}")),
        "{said}"
    );
}
