//! A guest thread on Linux: its passed calls run on the host's kernel without leaving the thread,
//! and every other call reaches the guest's kernel over its channel, which answers.
//!
//! Each test runs in a child process of its own, since a seccomp filter cannot be taken off
//! again. The child's own code sits where a host process's does, and the guest's code is put
//! low, where a guest's is.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use dsx_syscall::channel::{Call, Channel, Reply, Request, NARROWED, OWN_DESCRIPTOR};
use dsx_syscall::pass::{
    self, Descriptors, List, Narrowed, Processor, DESCRIPTORS_LEN, READ, READ_AT,
};
use dsx_syscall::trap::{self, Memory, Setup};

/// The host process's own pages in these tests: the test program and its libraries are there,
/// and the guest's code below. In a guest process the guest's kernel sets far fewer aside.
const HOST: std::ops::Range<u64> = 0x4000_0000_0000..1 << 48;
/// Where the guest's kernel set aside the host's pages for the guest thread's handler.
const THREAD_HOST_AT: u64 = 0x3900_0000;
const CODE_AT: u64 = 0x1000_0000;
const STACK_AT: u64 = 0x2000_0000;
const STACK_LEN: usize = 64 << 10;

use processor::{calls_code, exchange_code, one_call, EXIT, GETPID, READ_CALL};

const FUTEX: u64 = libc::SYS_futex as u64;
const WAIT: u64 = libc::FUTEX_WAIT as u64;
const WAKE: u64 = libc::FUTEX_WAKE as u64;
const PRIVATE: u64 = libc::FUTEX_PRIVATE_FLAG as u64;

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
    fn make_way(&self, _address: u64, _len: u64) -> bool {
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

/// Lets the page at `at`, whose code is written, be run too. The host's kernel makes the
/// processor see what was written as it does.
fn run_from(at: *mut u8) {
    let protection = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
    // SAFETY: a page of the test's own.
    assert_eq!(unsafe { libc::mprotect(at.cast(), 4096, protection) }, 0);
}

/// Maps `len` bytes at exactly `at`, for the guest's code or its stack.
fn map_at(at: u64, len: usize) -> *mut u8 {
    let protection = libc::PROT_READ | libc::PROT_WRITE;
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
                processor::set_result(context, 0x7eed);
            }
        }
        // SAFETY: a zeroed sigaction with a handler and SA_SIGINFO is whole.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_sigsys as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO;
            libc::sigaction(libc::SIGSYS, &action, std::ptr::null_mut());
        }
        let code = map_at(CODE_AT, 4096);
        let calls = [FUTEX, GETPID];
        for (index, number) in calls.iter().enumerate() {
            let bytes = one_call(*number as u32);
            // SAFETY: the page is the child's own and large enough.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), code.add(index * 64), bytes.len())
            };
        }
        run_from(code);
        let program = pass::filter(&List::first(), Processor::this().unwrap(), &HOST).unwrap();
        pass::install(&program, false).unwrap();
        type Guest = extern "C" fn(u64, u64, u64, u64) -> u64;
        // SAFETY: the page holds the code written above.
        let futex: Guest = unsafe { std::mem::transmute(CODE_AT as usize) };
        // SAFETY: as above.
        let getpid: Guest = unsafe { std::mem::transmute(CODE_AT as usize + 64) };
        let word = 0u32;
        let at = std::ptr::from_ref(&word) as u64;
        // A wake within the process passes: the host's kernel answers that nobody waits, and no
        // SIGSYS is raised.
        shared.set(0, futex(at, WAKE | PRIVATE, 1, 0));
        shared.set(1, TRAPPED.load(std::sync::atomic::Ordering::SeqCst));
        // A wait reads the word, so the handler makes it: SIGSYS, and the handler's answer is the
        // call's result.
        shared.set(3, futex(at, WAIT | PRIVATE, 1, 0));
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
    assert_eq!(shared.get(3), 0x7eed);
    assert_eq!(shared.get(4), FUTEX + 1);
    assert_eq!(shared.get(5), 0x7eed);
    assert_eq!(shared.get(6), GETPID + 1);
    assert_ne!(shared.get(7), 0x7eed);
}

/// The kernel's process holds the sockets a guest process made, and connects them on the guest
/// kernel's processors. Whatever runs in the guest process, that never waits.
#[test]
fn nfr5_a_guest_process_cannot_have_a_shared_socket_wait() {
    let status = in_child(|| {
        let kind = libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
        // SAFETY: plain values.
        let socket = unsafe { libc::socket(libc::AF_INET, kind, 0) };
        assert!(socket >= 0);
        let program = pass::filter(&List::first(), Processor::this().unwrap(), &HOST).unwrap();
        pass::install(&program, false).unwrap();
        // From here on as code that broke into the host process's own, which every call here
        // comes from.
        let refused = |done: i32| {
            assert_eq!(done, -1);
            let why = std::io::Error::last_os_error();
            assert_eq!(why.raw_os_error(), Some(libc::EPERM));
        };
        // SAFETY: plain values, and room of this frame's as large as is said.
        unsafe {
            refused(libc::fcntl(socket, libc::F_SETFL, 0));
            let mut off: libc::c_int = 0;
            refused(libc::ioctl(socket, libc::FIONBIO, &mut off));
            let long = libc::linger {
                l_onoff: 1,
                l_linger: 60_000,
            };
            refused(libc::setsockopt(
                socket,
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                std::ptr::from_ref(&long).cast(),
                std::mem::size_of_val(&long) as libc::socklen_t,
            ));
            let flags = libc::fcntl(socket, libc::F_GETFL);
            assert_ne!(flags & libc::O_NONBLOCK, 0);
            // What does not take it off is the process's own business.
            assert_eq!(libc::fcntl(socket, libc::F_SETFL, flags), 0);
        }
    });
    assert_eq!(status, 0);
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
        let guests_from = trap::allow_descriptors().unwrap() as i32;
        // A pipe with two bytes, its reading end at the guest's descriptor 5.
        let mut pipe = [0; 2];
        // SAFETY: plain calls on the child's own descriptors.
        unsafe {
            assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
            assert_eq!(libc::write(pipe[1], b"xy".as_ptr().cast(), 2), 2);
            assert_eq!(libc::dup2(pipe[0], guests_from + 5), guests_from + 5);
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
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096));
        // SAFETY: the mapping is the table's, aligned and long enough.
        let descriptors = unsafe { Descriptors::at(table) };
        descriptors.set(5, READ);

        let code = map_at(CODE_AT, 4096);
        let buffer = CODE_AT + 2048;
        let bytes = exchange_code(buffer);
        // SAFETY: the page is the child's own and large enough.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code, bytes.len()) };
        run_from(code);
        map_at(STACK_AT, STACK_LEN);
        let results = map_at(0x3800_0000, 4096).cast::<u64>();

        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: a new descriptor of the channel's file, which the kernel's end owns.
        let kernel = unsafe {
            let file = libc::dup(channel.handles()[0] as i32);
            Channel::open([file as usize, usize::MAX, usize::MAX], Channel::SPIN).unwrap()
        };
        trap::prepare(Setup {
            list: List::first(),
            host: HOST,
            descriptors: table,
            socket: sockets[0],
            bell: -1,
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
                        kernel.reply(Reply::SetFrame(processor::frame(
                            CODE_AT,
                            STACK_AT + STACK_LEN as u64,
                            results_at,
                        )));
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
        shared.set(
            15,
            (unsafe { libc::fcntl(guests_from + 9, libc::F_GETFD) } >= 0) as u64,
        );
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

/// Which file the descriptor `number` is of: its device and its number there. 0 for none.
fn file_at(number: i32) -> (u64, u64) {
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut about: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: the call writes at most the structure.
    if unsafe { libc::fstat(number, &mut about) } != 0 {
        return (0, 0);
    }
    (about.st_dev, about.st_ino)
}

/// Whatever makes a descriptor in the process of a guest, a call the kernel has a thread make, a
/// library or what the kernel's process sends it, the guest may be given the same number while it is
/// there. Both stay what they are.
#[test]
fn nfr5_a_guest_is_given_no_number_that_its_process_has_a_descriptor_at() {
    let shared = Shared::new();
    let status = in_child(|| {
        let guests_from = trap::allow_descriptors().unwrap() as i32;
        let mut pipe = [0; 2];
        let mut sockets = [0; 2];
        // SAFETY: plain calls on the child's own descriptors.
        unsafe {
            assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
            assert_eq!(
                libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, sockets.as_mut_ptr()),
                0
            );
        }
        let code = map_at(CODE_AT, 4096);
        let bytes = calls_code(&[(GETPID, [0; 6]), (EXIT, [0; 6])]);
        // SAFETY: the page is the child's own and large enough.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code, bytes.len()) };
        run_from(code);
        map_at(STACK_AT, STACK_LEN);
        let results = map_at(0x3800_0000, 4096) as u64;
        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: a new descriptor of the channel's file, which the kernel's end owns.
        let kernel = unsafe {
            let file = libc::dup(channel.handles()[0] as i32);
            Channel::open([file as usize, usize::MAX, usize::MAX], Channel::SPIN).unwrap()
        };
        trap::prepare(Setup {
            list: List::first(),
            host: HOST,
            descriptors: map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096)),
            socket: sockets[0],
            bell: -1,
            report: 2,
            memory: &NO_MEMORY,
        })
        .unwrap();

        let null = c"/dev/null".as_ptr() as u64;
        let name = c"own".as_ptr() as u64;
        let own = std::process::id().into();
        let here = libc::AT_FDCWD as u64;
        let (inet, datagrams) = (libc::AF_INET as u64, libc::SOCK_DGRAM as u64);
        let makes = [
            (libc::SYS_memfd_create, [name, 0, 0, 0, 0, 0]),
            (libc::SYS_eventfd2, [0; 6]),
            (libc::SYS_epoll_create1, [0; 6]),
            (libc::SYS_inotify_init1, [0; 6]),
            (libc::SYS_openat, [here, null, 0, 0, 0, 0]),
            (libc::SYS_dup, [2, 0, 0, 0, 0, 0]),
            (libc::SYS_socket, [inet, datagrams, 0, 0, 0, 0]),
            (libc::SYS_pidfd_open, [own, 0, 0, 0, 0, 0]),
        ];
        let (kernel_socket, given) = (sockets[1], pipe[1]);
        let kernel = std::thread::spawn(move || {
            let done = |reply| {
                kernel.reply(reply);
                match kernel.next() {
                    Some(Request::Done(result)) => result as i64,
                    said => panic!("no answer, but {said:?}"),
                }
            };
            // What is sent stays with the sender too.
            // SAFETY: the child's own descriptor.
            let send = || send_descriptor(kernel_socket, unsafe { libc::dup(given) });
            // One bit for each way to make a descriptor after which something was not as it should.
            let mut wrong = 0u64;
            loop {
                match kernel.next() {
                    Some(Request::Start { .. }) => {
                        kernel.reply(Reply::SetFrame(processor::frame(
                            CODE_AT,
                            STACK_AT + STACK_LEN as u64,
                            results,
                        )));
                    }
                    Some(Request::Syscall(Call { number: GETPID, .. })) => {
                        for way in 0..=makes.len() {
                            let made = match makes.get(way) {
                                Some((number, arguments)) => done(Reply::Host(Call {
                                    number: *number as u64,
                                    arguments: *arguments,
                                    next: 0,
                                })),
                                None => {
                                    send();
                                    done(Reply::TakeDescriptor {
                                        number: OWN_DESCRIPTOR,
                                    })
                                }
                            };
                            assert!(made >= 0, "way {way} made no descriptor: {made}");
                            let was = file_at(made as i32);
                            // Another file for the guest than the one the process may have by now.
                            let mut files = [0; 2];
                            // SAFETY: room for both ends, which are the child's own.
                            assert_eq!(unsafe { libc::pipe(files.as_mut_ptr()) }, 0);
                            send_descriptor(kernel_socket, files[0]);
                            let taken = done(Reply::TakeDescriptor {
                                number: made as u64,
                            });
                            let theirs = file_at(guests_from + made as i32);
                            let fine = taken == 0
                                && file_at(made as i32) == was
                                && theirs == file_at(files[1])
                                && theirs != was;
                            wrong |= u64::from(!fine) << way;
                        }
                        kernel.reply(Reply::Return(1));
                    }
                    Some(Request::Syscall(_)) => {
                        kernel.reply(Reply::End);
                        return wrong;
                    }
                    said => panic!("the guest thread said {said:?}"),
                }
            }
        });
        trap::enter(channel, THREAD_HOST_AT);
        shared.set(0, 1);
        shared.set(1, kernel.join().unwrap());
    });
    assert_eq!(status, 0, "the child did not run to its end");
    assert_eq!(shared.get(0), 1);
    let wrong = shared.get(1);
    assert_eq!(wrong, 0, "ways to make a descriptor, by bit: {wrong:#b}");
}

#[test]
fn fr49_a_kick_before_a_thread_has_its_code_takes_it_to_the_kernel() {
    let shared = Shared::new();
    let status = in_child(|| {
        // Where the thread is to run, and nothing is: its page comes with its first instruction.
        const NOWHERE: u64 = CODE_AT + 0x1_0000;
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096));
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
            bell: -1,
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
            let frame = processor::frame(NOWHERE, STACK_AT, 0);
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
    const WAIT_BITSET: u64 = 9;
    const LATER: u64 = 3_600_000_000_000;
    const ROUNDS: usize = 200;
    let failed = |error: i32| (-i64::from(error)) as u64;
    let shared = Shared::new();
    let status = in_child(|| {
        let code = map_at(CODE_AT, 4096);
        let bytes = calls_code(&[(GETPID, [0; 6]), (EXIT, [0; 6])]);
        // SAFETY: the page is the child's own and large enough.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code, bytes.len()) };
        run_from(code);
        map_at(STACK_AT, STACK_LEN);
        let results = map_at(0x3700_0000, 4096) as u64;
        // The word nobody ever changes from 0.
        let word = map_at(0x3800_0000, 4096) as u64;
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096));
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
            bell: -1,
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
            let frame = processor::frame(CODE_AT, STACK_AT + STACK_LEN as u64, results);
            kernel.reply(Reply::SetFrame(frame));
            let Some(Request::Syscall(Call { number: GETPID, .. })) = kernel.next() else {
                panic!("the thread made no call");
            };
            let wait = |value: u64, until: [u64; 2]| Reply::Wait {
                call: Call {
                    number: libc::SYS_futex as u64,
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
            // The kernel's side is told of the wait without a word to the thread, which hears
            // none: the call as the guest's kernel had it made, and the guest's stack.
            let (told, stack) = loop {
                if let Some(told) = kernel.waiting() {
                    break told;
                }
                std::thread::yield_now();
            };
            let futex = libc::SYS_futex as u64;
            let there = told.number == futex && told.arguments[..3] == [word, WAIT_BITSET, 0];
            shared.set(5, u64::from(there && stack == STACK_AT + STACK_LEN as u64));
            // SAFETY: a wake changes no memory.
            while unsafe { libc::syscall(libc::SYS_futex, word, libc::FUTEX_WAKE, 1) } != 1 {
                std::thread::yield_now();
            }
            shared.set(3, done());
            shared.set(6, u64::from(kernel.waiting().is_none()));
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
    assert_eq!(shared.get(5), 1, "the wait was not told");
    assert_eq!(shared.get(6), 1, "a wait that was over was told");
}

#[test]
fn fr49_a_passed_call_that_finds_no_memory_or_must_end_goes_to_the_guest_kernel() {
    /// Nothing is there until the guest's kernel would bring it.
    const NOWHERE: u64 = 0x1f00_0000;
    /// A page, and nothing behind it.
    const BUFFER: u64 = 0x2800_0000;
    const PAGE: u64 = 4096;
    const PREAD: u64 = libc::SYS_pread64 as u64;
    const PREADV: u64 = libc::SYS_preadv as u64;
    const GETRANDOM: u64 = libc::SYS_getrandom as u64;
    /// The seconds a wait has, and as much time as the test may take, in nanoseconds.
    const LATER: u64 = 3600;
    const SLACK: u64 = 30_000_000_000;
    // Of the buffer's page: a time, the parts of a preadv, and a word nobody changes from 0.
    const TIME: u64 = BUFFER;
    const PARTS: u64 = BUFFER + 64;
    const WORD: u64 = BUFFER + 128;
    const INTO: u64 = BUFFER + 1024;
    let shared = Shared::new();
    let status = in_child(|| {
        let mut file = std::env::temp_dir();
        file.push(format!("dsx-trap-{}", std::process::id()));
        std::fs::write(&file, b"12345678").unwrap();
        let open = std::fs::File::open(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        // The guest's descriptor 5.
        let place = trap::allow_descriptors().unwrap() as i32 + 5;
        // SAFETY: a plain call on the child's own descriptors.
        let there = unsafe { libc::dup2(std::os::fd::IntoRawFd::into_raw_fd(open), place) };
        assert_eq!(there, place);
        let calls = [
            (FUTEX, [NOWHERE, WAIT | PRIVATE, 1, 0, 0, 0]),
            (PREAD, [5, NOWHERE, 8, 0, 0, 0]),
            // Four bytes find memory, and four do not.
            (PREAD, [5, BUFFER + PAGE - 4, 8, 0, 0, 0]),
            (PREADV, [5, PARTS, 2, 0, 0, 0]),
            (GETRANDOM, [BUFFER + PAGE - 4, 8, 0, 0, 0, 0]),
            // The file ends before what is asked for: the read is whole.
            (PREAD, [5, INTO, 100, 0, 0, 0]),
            (FUTEX, [WORD, WAIT | PRIVATE, 0, TIME, 0, 0]),
            (FUTEX, [WORD, WAIT | PRIVATE, 0, 0, 0, 0]),
            (EXIT, [0; 6]),
        ];
        let code = map_at(CODE_AT, 4096);
        let bytes = calls_code(&calls);
        assert!(bytes.len() <= 4096);
        // SAFETY: the page is the child's own and large enough.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code, bytes.len()) };
        run_from(code);
        map_at(STACK_AT, STACK_LEN);
        let buffer = map_at(BUFFER, PAGE as usize).cast::<u64>();
        for (at, word) in [
            (TIME, LATER),
            (PARTS, INTO),
            (PARTS + 8, 4),
            (PARTS + 16, NOWHERE),
            (PARTS + 24, 4),
        ] {
            // SAFETY: a word of the child's own page.
            unsafe { buffer.add((at - BUFFER) as usize / 8).write(word) };
        }
        let results = map_at(0x3700_0000, 4096).cast::<u64>();
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096));
        // SAFETY: the mapping is the table's, aligned and long enough.
        unsafe { Descriptors::at(table) }.set(5, READ_AT);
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
            bell: -1,
            report: 2,
            memory: &NO_MEMORY,
        })
        .unwrap();
        let results_at = results as u64;
        let [seconds, nanoseconds] = monotonic(LATER * 1_000_000_000);
        let ends = seconds * 1_000_000_000 + nanoseconds;
        let kernel = std::thread::spawn(move || {
            let Some(Request::Start { place }) = kernel.next() else {
                panic!("the thread did not start");
            };
            let frame = processor::frame(CODE_AT, STACK_AT + STACK_LEN as u64, results_at);
            kernel.reply(Reply::SetFrame(frame));
            // Each call that found no memory comes whole, as the thread made it.
            for (index, (number, arguments)) in calls.iter().take(5).enumerate() {
                match kernel.next() {
                    Some(Request::Syscall(call)) => {
                        assert_eq!((call.number, call.arguments), (*number, *arguments));
                    }
                    other => panic!("the thread said {other:?} of call {index}"),
                }
                kernel.reply(Reply::Return(100 + index as u64));
            }
            // A kick ends each wait, whether it finds the thread still in its code, before the
            // wait or in it.
            let mut broke = Vec::new();
            while broke.len() < 2 {
                // SAFETY: plain values: the guest thread, which the channel keeps.
                unsafe {
                    libc::syscall(libc::SYS_tgkill, libc::getpid(), place, trap::kick_signal())
                };
                match kernel.next() {
                    Some(Request::Stopped) => kernel.reply(Reply::Resume),
                    Some(Request::Broke {
                        call,
                        result,
                        until,
                    }) => {
                        broke.push((call.arguments, result as i64, until));
                        kernel.reply(Reply::Return(200 + broke.len() as u64));
                    }
                    other => panic!("the thread said {other:?} of its wait"),
                }
            }
            match kernel.next() {
                Some(Request::Syscall(Call { number: EXIT, .. })) => kernel.reply(Reply::End),
                other => panic!("the thread said {other:?} at its end"),
            }
            broke
        });
        let after = trap::enter(channel, THREAD_HOST_AT);
        let broke = kernel.join().unwrap();
        assert_eq!(after, trap::After::End);
        // The guest's kernel ends either wait as Linux does: the one with a time goes on to the
        // moment that time says, counted from the call.
        let (arguments, result, until) = broke[0];
        assert_eq!((arguments, result), (calls[6].1, -516));
        assert!((ends..ends + SLACK).contains(&until));
        assert_eq!(broke[1], (calls[7].1, -512, 0));
        for index in 0..8 {
            // SAFETY: the results page is the child's own; the guest thread is done with it.
            shared.set(index, unsafe { results.add(index).read() });
        }
        // SAFETY: the buffer's page is the child's own.
        shared.set(8, unsafe {
            buffer.add((INTO - BUFFER) as usize / 8).read()
        });
    });
    assert_eq!(status, 0, "the child did not run to its end");
    let said: Vec<u64> = (0..8).map(|index| shared.get(index)).collect();
    assert_eq!(said, [100, 101, 102, 103, 104, 8, 201, 202]);
    assert_eq!(shared.get(8), u64::from_ne_bytes(*b"12345678"));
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
    fn make_way(&self, _address: u64, _len: u64) -> bool {
        true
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
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096));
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
            bell: -1,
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

#[test]
fn fr21_nfr5_a_guest_process_that_cannot_go_on_rings_with_its_thread_and_waits() {
    let shared = Shared::new();
    let status = in_child(|| {
        let table = map_at(0x3000_0000, DESCRIPTORS_LEN.next_multiple_of(4096));
        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: new descriptors, of the channel's file, which the kernel's end owns, and of a
        // bell.
        let (kernel, bell) = unsafe {
            let file = libc::fcntl(channel.handles()[0] as i32, libc::F_DUPFD_CLOEXEC, 100);
            assert!(file >= 100);
            let kernel = Channel::open([file as usize, usize::MAX, usize::MAX], Channel::SPIN);
            (kernel.unwrap(), libc::eventfd(0, libc::EFD_CLOEXEC))
        };
        assert!(bell >= 0);
        trap::prepare(Setup {
            list: List::first(),
            host: HOST,
            descriptors: table,
            socket: -1,
            bell,
            report: 2,
            memory: &FAULTS,
        })
        .unwrap();
        // SAFETY: a plain call.
        shared.set(0, unsafe { libc::syscall(libc::SYS_gettid) } as u64);
        let heard = &shared as *const Shared as usize;
        std::thread::spawn(move || {
            kernel.next();
            kernel.reply(Reply::Resume);
            // What the kernel's process does: it hears the bell, and has this process ended.
            let mut count = 0u64;
            // SAFETY: eight bytes of this frame's, which an eventfd writes; the parent's words
            // outlive this process; and the process ends here.
            unsafe {
                assert_eq!(libc::read(bell, (&raw mut count).cast(), 8), 8);
                (*(heard as *const Shared)).set(1, count);
                libc::_exit(3)
            }
        });
        trap::enter(channel, THREAD_HOST_AT);
    });
    // It did not end itself, which it does with 125.
    assert_eq!(status, 3);
    assert_eq!(shared.get(1), shared.get(0) << 32);
}

/// What the tests know of the processor: its calls' numbers, its code and its registers.
#[cfg(target_arch = "x86_64")]
mod processor {
    use dsx_syscall::channel::{Frame, FRAME};
    use dsx_syscall::x86_64::{FRAME_FS_BASE, FRAME_RFLAGS, FRAME_RIP};

    pub const READ_CALL: u64 = 0;
    pub const GETPID: u64 = 39;
    pub const EXIT: u64 = 60;

    /// The registers a thread starts with: its code, its stack and where its results go.
    pub fn frame(code: u64, stack: u64, results: u64) -> Frame {
        let mut frame: Frame = [0; FRAME];
        // rbx, and rsp behind it.
        frame[3] = results;
        frame[4] = stack;
        frame[FRAME_RIP] = code;
        frame[FRAME_RFLAGS] = 0x202;
        frame[FRAME_FS_BASE] = 0;
        frame
    }

    pub fn set_result(context: &mut libc::ucontext_t, result: u64) {
        context.uc_mcontext.gregs[libc::REG_RAX as usize] = result as i64;
    }

    /// x86-64 code that makes one call with three arguments, as a C function with the call's
    /// arguments: `mov r10, rcx; mov eax, number; syscall; ret`.
    pub fn one_call(number: u32) -> Vec<u8> {
        let mut code = vec![0x49, 0x89, 0xca, 0xb8];
        code.extend_from_slice(&number.to_le_bytes());
        code.extend_from_slice(&[0x0f, 0x05, 0xc3]);
        code
    }

    /// The guest's code of the whole exchange: a read of a passed descriptor, getpid, the same read
    /// once more, then exit. Each result goes in a word from the frame's `results` on.
    pub fn exchange_code(buffer: u64) -> Vec<u8> {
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

    /// Code that makes `calls`, each a number and its arguments, one after the other. The result
    /// of each goes in a word from the frame's `results` on.
    pub fn calls_code(calls: &[(u64, [u64; 6])]) -> Vec<u8> {
        let mut code = Vec::new();
        for (index, (number, arguments)) in calls.iter().enumerate() {
            // mov <register>, <argument>: rdi, rsi, rdx, r10, r8 and r9
            let into = [
                [0x48, 0xbf],
                [0x48, 0xbe],
                [0x48, 0xba],
                [0x49, 0xba],
                [0x49, 0xb8],
                [0x49, 0xb9],
            ];
            for (register, argument) in into.iter().zip(arguments) {
                code.extend_from_slice(register);
                code.extend_from_slice(&argument.to_le_bytes());
            }
            code.push(0xb8); // mov eax, <number>
            code.extend_from_slice(&(*number as u32).to_le_bytes());
            code.extend_from_slice(&[0x0f, 0x05]);
            code.extend_from_slice(&[0x48, 0x89, 0x83]); // mov [rbx + <8 * index>], rax
            code.extend_from_slice(&(8 * index as u32).to_le_bytes());
        }
        code.extend_from_slice(&[0x0f, 0x0b]); // ud2: never reached
        code
    }
}

#[cfg(target_arch = "aarch64")]
mod processor {
    use dsx_syscall::aarch64::{FRAME_PC, FRAME_SP};
    use dsx_syscall::channel::{Frame, FRAME};

    pub const READ_CALL: u64 = 63;
    pub const GETPID: u64 = 172;
    pub const EXIT: u64 = 93;

    /// The registers a thread starts with: its code, its stack and where its results go, x19.
    pub fn frame(code: u64, stack: u64, results: u64) -> Frame {
        let mut frame: Frame = [0; FRAME];
        frame[19] = results;
        frame[FRAME_SP] = stack;
        frame[FRAME_PC] = code;
        frame
    }

    pub fn set_result(context: &mut libc::ucontext_t, result: u64) {
        context.uc_mcontext.regs[0] = result;
    }

    /// ARM64 code that makes one call with its first arguments, as a C function with them.
    pub fn one_call(number: u32) -> Vec<u8> {
        bytes(&[put(8, number), SVC, 0xd65f_03c0])
    }

    /// The guest's code of the whole exchange: a read of a passed descriptor, getpid, the same read
    /// once more, then exit. Each result goes in a word from the frame's `results` on.
    pub fn exchange_code(buffer: u64) -> Vec<u8> {
        let read = [
            put(0, 5),
            put(1, buffer as u32 & 0xffff),
            // movk x1, #<high half>, lsl #16
            0xf2a0_0001 | (buffer as u32 >> 16) << 5,
            put(2, 1),
            put(8, READ_CALL as u32),
            SVC,
        ];
        // str x0, [x19, #<word> * 8]
        let keep = |word: u32| 0xf900_0000 | word << 10 | 19 << 5;
        let mut code = read.to_vec();
        code.extend([keep(0), put(8, GETPID as u32), SVC, keep(1)]);
        code.extend(read);
        // The last is udf: never reached.
        code.extend([keep(2), put(0, 0), put(8, EXIT as u32), SVC, 0]);
        bytes(&code)
    }

    /// Code that makes `calls`, each a number and its arguments, one after the other. The result
    /// of each goes in a word from the frame's `results` on.
    pub fn calls_code(calls: &[(u64, [u64; 6])]) -> Vec<u8> {
        let mut code = Vec::new();
        for (index, (number, arguments)) in calls.iter().enumerate() {
            for (register, argument) in arguments.iter().enumerate() {
                code.push(put(register as u32, *argument as u32 & 0xffff));
                for part in 1..4u32 {
                    // movk x<register>, #<part of the argument>, lsl #<16 * part>
                    let bits = (*argument >> (16 * part)) as u32 & 0xffff;
                    code.push(0xf280_0000 | part << 21 | bits << 5 | register as u32);
                }
            }
            code.extend([put(8, *number as u32), SVC]);
            code.push(0xf900_0000 | (index as u32) << 10 | 19 << 5); // str x0, [x19, #8 * index]
        }
        code.push(0); // udf: never reached
        bytes(&code)
    }

    /// `movz x<register>, #<value>`
    fn put(register: u32, value: u32) -> u32 {
        assert!(value < 1 << 16);
        0xd280_0000 | value << 5 | register
    }

    const SVC: u32 = 0xd400_0001;

    fn bytes(code: &[u32]) -> Vec<u8> {
        code.iter().flat_map(|it| it.to_le_bytes()).collect()
    }
}
