//! The threads that make calls for the kernel's process ([`dsx_process::errands`]), here in the
//! test's own process.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use dsx_process::errands::{self, Errands, LARGE, ORDERS_MOST, PAGES_LEN};
use dsx_syscall::pass::Instruction;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

const PAGE: u64 = 4096;

/// `len` bytes of this process for one test alone, which take no memory until they are written.
fn room(len: u64, protection: i32) -> u64 {
    // SAFETY: a new mapping anywhere the host chooses.
    let at = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len as usize,
            protection,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        )
    };
    assert_ne!(at, libc::MAP_FAILED);
    at as u64
}

/// Held while this process has the end of a pipe that a thread of a test is to write. A thread that begins,
/// and a process, has a copy of every descriptor that is there then: the pipe of another test would end
/// with that one too, and [`end`] would wait for it.
fn starting() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A thread that carries out orders, and where its pages are.
fn started(begins: errands::Begins) -> (Errands, u64) {
    let _starting = starting();
    let (errands, theirs) = Errands::new().unwrap();
    let place = room(PAGES_LEN as u64, libc::PROT_NONE);
    // SAFETY: the room is this thread's alone, and stays; the descriptor is copied into the
    // thread's table as it begins. This thread's signals are let in again after.
    unsafe {
        errands::map(&theirs.pages, place, begins).unwrap();
        assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
        let had = errands::hold_signals();
        errands::begin(place, theirs.answers.as_raw_fd()).unwrap();
        libc::pthread_sigmask(libc::SIG_SETMASK, &had, std::ptr::null_mut());
    }
    (errands, place)
}

/// Ends the thread, which nothing of the C library knows of.
fn end(errands: &Errands) {
    let ended = errands.call(libc::SYS_exit, [0; 6]).unwrap_err();
    assert_eq!(ended.kind(), ErrorKind::BrokenPipe, "its pipe ends with it");
}

unsafe extern "C" fn none(_stack: u64) -> ! {
    std::process::abort()
}

const NOWHERE: u64 = -1i32 as u32 as u64;

#[test]
fn fr49_a_thread_makes_the_calls_it_is_told_and_says_what_they_returned() {
    let (errands, _) = started(none);
    let own = std::process::id() as u64;
    assert_eq!(errands.call(libc::SYS_getpid, [0; 6]).unwrap(), own);
    let refused = errands.call(libc::SYS_close, [NOWHERE, 0, 0, 0, 0, 0]);
    assert_eq!(refused.unwrap_err().raw_os_error(), Some(libc::EBADF));
    // An address is only said to be a large value.
    let at = room(PAGE, libc::PROT_NONE);
    let map = |at: u64| {
        [
            at,
            PAGE,
            (libc::PROT_READ | libc::PROT_WRITE) as u64,
            (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED) as u64,
            u64::MAX,
            0,
        ]
    };
    assert_eq!(errands.call(libc::SYS_mmap, map(at)).unwrap(), LARGE);
    // SAFETY: mapped just now for this test, to read and write.
    unsafe { (at as *mut u8).write_volatile(7) };
    end(&errands);
}

/// A result is said by one write or by two, and each value comes back as it is, up to those that are
/// only said to be large.
#[test]
fn nfr1_a_result_comes_back_whole_whether_it_is_said_once_or_twice() {
    let file = std::fs::File::open("/proc/self/exe").unwrap();
    let (errands, _) = started(none);
    // Where a file's reader is set to is what the call returns, and it may be past the file's end.
    let seek = |to: u64| {
        let to = [file.as_raw_fd() as u64, to, libc::SEEK_SET as u64, 0, 0, 0];
        errands.call(libc::SYS_lseek, to).unwrap()
    };
    let around = |value: u64| [value - 1, value, value + 1];
    for value in [1, 1_023, 1_024, 2_047, 2_048, 4_095, 4_096, 4 << 20] {
        for value in around(value) {
            assert_eq!(seek(value), value);
        }
    }
    assert_eq!(seek(LARGE - 1), LARGE - 1);
    for large in [LARGE, LARGE + 1, 1 << 24, 1 << 40] {
        assert_eq!(seek(large), LARGE);
    }
    // One that takes longer than anybody waits awake for it.
    let long = libc::timespec {
        tv_sec: 0,
        tv_nsec: 20_000_000,
    };
    let sleep = [std::ptr::from_ref(&long) as u64, 0, 0, 0, 0, 0];
    assert_eq!(errands.call(libc::SYS_nanosleep, sleep).unwrap(), 0);
    end(&errands);
}

/// A thread that is woken before its orders are there waits for them awake, for a moment alone, and
/// carries them out as ever.
#[test]
fn nfr1_a_thread_woken_early_sleeps_again_and_takes_its_orders() {
    let (errands, place) = started(none);
    let wake = || {
        // SAFETY: the word is mapped for as long as the test runs; the call only wakes.
        unsafe {
            let word = errands::turn_at(place) as *const u32;
            libc::syscall(libc::SYS_futex, word, libc::FUTEX_WAKE, 1)
        }
    };
    let thread = errands.call(libc::SYS_gettid, [0; 6]).unwrap();
    let sleeps = || {
        let stat = std::fs::read_to_string(format!("/proc/self/task/{thread}/stat")).unwrap();
        stat.rsplit(") ").next().unwrap().starts_with('S')
    };
    for _ in 0..1_000 {
        wake();
        assert_eq!(errands.call(libc::SYS_gettid, [0; 6]).unwrap(), thread);
    }
    while wake() == 0 {
        std::thread::yield_now();
    }
    // The kernel's process wakes it the same way: once it sleeps again, and with nothing to do.
    while !errands.rouse() {
        std::thread::yield_now();
    }
    // Far longer than it may wait awake, however busy the computer is.
    std::thread::sleep(1_000 * errands::AWAKE);
    assert!(
        sleeps(),
        "it does not wait awake for orders that never come"
    );
    assert_eq!(errands.call(libc::SYS_gettid, [0; 6]).unwrap(), thread);
    end(&errands);
}

#[test]
fn fr49_calls_that_wait_are_made_in_turn_up_to_the_first_that_fails() {
    let (errands, _) = started(none);
    let at = room(PAGE, libc::PROT_READ | libc::PROT_WRITE);
    let protect = |how: i32| [at, PAGE, how as u64, 0, 0, 0];
    let writable = || {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let line = maps.lines().find(|line| {
            let (from, to) = line.split_once(' ').unwrap().0.split_once('-').unwrap();
            let ends = [from, to].map(|end| u64::from_str_radix(end, 16).unwrap());
            (ends[0]..ends[1]).contains(&at)
        });
        line.unwrap().split(' ').nth(1).unwrap().contains('w')
    };
    let (none, both) = (libc::PROT_NONE, libc::PROT_READ | libc::PROT_WRITE);
    errands.later(libc::SYS_mprotect, protect(both)).unwrap();
    errands.later(libc::SYS_mprotect, protect(none)).unwrap();
    assert!(writable(), "nothing is made before it is asked for");
    errands.done().unwrap();
    assert!(!writable());
    errands
        .later(libc::SYS_close, [NOWHERE, 0, 0, 0, 0, 0])
        .unwrap();
    errands.later(libc::SYS_mprotect, protect(both)).unwrap();
    let failed = errands.done().unwrap_err();
    assert_eq!(failed.raw_os_error(), Some(libc::EBADF));
    assert!(!writable(), "nothing is made after one that failed");
    // Which it was is known, and nothing else's error is taken for it.
    let named = Some("close(0xffffffff, 0x0, 0x0, 0x0, 0x0, 0x0)".to_string());
    assert_eq!(errands.named(&failed), named);
    let other = std::io::Error::from_raw_os_error(libc::EPERM);
    assert_eq!(errands.named(&other), None);
    // More than the page holds go in parts.
    for _ in 0..ORDERS_MOST {
        errands.later(libc::SYS_mprotect, protect(none)).unwrap();
    }
    errands.later(libc::SYS_mprotect, protect(both)).unwrap();
    errands.done().unwrap();
    assert!(writable());
    end(&errands);
}

/// What nobody waits for is done all the same. The bell says when, and the next that is asked for
/// hears how it went.
#[test]
fn nfr5_an_errand_that_nobody_waits_for_rings_a_bell_when_it_is_done() {
    // The thread begins with the descriptors that are there then.
    // SAFETY: plain values; the descriptor is this test's.
    let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
    assert!(bell >= 0);
    let mut ends = [0; 2];
    // SAFETY: the call writes the two, which are this test's.
    assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
    let (errands, _) = started(none);
    let read_bell = || {
        let mut count = 0u64;
        // SAFETY: eight bytes of this frame's; the call waits until the bell rings.
        let read = unsafe { libc::read(bell, std::ptr::from_mut(&mut count).cast(), 8) };
        assert_eq!(read, 8);
    };
    // The thread says its answer and then looks for a bell. One that was put there for the next errand by
    // then rings once more, before that is done: a bell says to look, and rings again when it is done.
    let rung = || loop {
        read_bell();
        if errands.idle() {
            break;
        }
    };
    let rings = || {
        let mut waits = libc::pollfd {
            fd: bell,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one entry, which lives for the call.
        unsafe { libc::poll(&mut waits, 1, 0) == 1 }
    };
    let own = std::process::id() as u64;
    // It waits until this side writes into the pipe.
    let mut byte = 0u8;
    let read = [
        ends[0] as u64,
        std::ptr::from_mut(&mut byte) as u64,
        1,
        0,
        0,
        0,
    ];
    assert!(errands.idle(), "nothing was asked of it");
    errands.later(libc::SYS_read, read).unwrap();
    errands.leave(bell as u64);
    assert!(!errands.idle(), "it waits still");
    // SAFETY: one byte of this frame's.
    assert_eq!(unsafe { libc::write(ends[1], [7u8].as_ptr().cast(), 1) }, 1);
    rung();
    assert!(errands.idle());
    // SAFETY: written by the thread, which is done with it.
    assert_eq!(unsafe { std::ptr::from_ref(&byte).read_volatile() }, 7);
    assert_eq!(errands.call(libc::SYS_getpid, [0; 6]).unwrap(), own);
    errands
        .later(libc::SYS_close, [NOWHERE, 0, 0, 0, 0, 0])
        .unwrap();
    errands.leave(bell as u64);
    rung();
    let failed = errands.call(libc::SYS_getpid, [0; 6]).unwrap_err();
    assert_eq!(failed.raw_os_error(), Some(libc::EBADF));
    assert_eq!(errands.call(libc::SYS_getpid, [0; 6]).unwrap(), own);
    // A thread that answered this is done with every bell before it.
    let past_bells = || {
        assert_eq!(errands.call(libc::SYS_getpid, [0; 6]).unwrap(), own);
        if rings() {
            read_bell();
        }
    };
    past_bells();
    // Where only a failure is news, that alone rings.
    errands.later(libc::SYS_getpid, [0; 6]).unwrap();
    errands.leave_quietly(bell as u64);
    assert_eq!(errands.left().unwrap(), own);
    assert_eq!(errands.left().unwrap(), 0, "it is said once");
    assert_eq!(errands.call(libc::SYS_getpid, [0; 6]).unwrap(), own);
    assert!(!rings(), "nothing failed");
    errands
        .later(libc::SYS_close, [NOWHERE, 0, 0, 0, 0, 0])
        .unwrap();
    errands.leave_quietly(bell as u64);
    rung();
    let failed = errands.left().unwrap_err();
    assert_eq!(failed.raw_os_error(), Some(libc::EBADF));
    let named = Some("close(0xffffffff, 0x0, 0x0, 0x0, 0x0, 0x0)".to_string());
    assert_eq!(errands.named(&failed), named);
    // Who finds it busy may still ask for the bell.
    errands.later(libc::SYS_read, read).unwrap();
    errands.leave_quietly(bell as u64);
    assert!(!errands.idle_or_rings(bell as u64), "it waits still");
    // SAFETY: one byte of this frame's.
    assert_eq!(unsafe { libc::write(ends[1], [8u8].as_ptr().cast(), 1) }, 1);
    rung();
    assert!(errands.idle_or_rings(bell as u64));
    assert_eq!(errands.left().unwrap(), 1);
    // Nothing that waits for no answer rings where somebody does.
    past_bells();
    for _ in 0..2 {
        assert_eq!(errands.call(libc::SYS_getpid, [0; 6]).unwrap(), own);
    }
    assert!(!rings(), "somebody waited for each");
    end(&errands);
    for it in [bell, ends[0], ends[1]] {
        // SAFETY: this test's own, which nothing uses any more.
        unsafe { libc::close(it) };
    }
}

#[test]
fn fr49_what_a_thread_opens_and_closes_is_in_a_descriptor_table_of_its_own() {
    let file = std::fs::File::open("/proc/self/exe").unwrap();
    let held = file.as_raw_fd() as u64;
    let (errands, _) = started(none);
    let look = |errands: &Errands| {
        errands
            .call(libc::SYS_fcntl, [held, libc::F_GETFD as u64, 0, 0, 0, 0])
            .map_err(|error| error.raw_os_error())
    };
    assert!(look(&errands).is_ok(), "it begins with what the caller had");
    errands
        .call(libc::SYS_close, [held, 0, 0, 0, 0, 0])
        .unwrap();
    assert_eq!(look(&errands), Err(Some(libc::EBADF)));
    // SAFETY: plain values; the descriptor is this test's.
    assert!(unsafe { libc::fcntl(held as i32, libc::F_GETFD) } >= 0);
    end(&errands);
}

/// The orders are where the thread's process may only read, so the host's kernel cannot write the
/// message back: the descriptor comes all the same, and its number is said beside it.
#[test]
fn fr49_a_descriptor_comes_to_a_thread_and_goes_from_it_by_orders_it_cannot_write() {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixDatagram;
    let (ours, theirs) = UnixDatagram::pair().unwrap();
    let socket = theirs.as_raw_fd();
    let (errands, place) = started(none);
    let control = room(PAGE, libc::PROT_READ | libc::PROT_WRITE);
    let file = std::fs::File::open("/proc/self/exe").unwrap();
    send(&ours, file.as_raw_fd());
    let told = errands.take(socket, place, control).unwrap();
    assert!((control..control + errands::CONTROL_LEN as u64).contains(&told));
    // SAFETY: an `int` that the host's kernel wrote in the room above.
    let number = unsafe { (told as *const i32).read_volatile() };
    // The thread's table is its own: this one has no such descriptor, or another.
    let flags = errands.call(
        libc::SYS_fcntl,
        [number as u64, libc::F_GETFD as u64, 0, 0, 0, 0],
    );
    assert_eq!(flags.unwrap(), libc::FD_CLOEXEC as u64);
    errands.give(socket, place, number).unwrap();
    let back = receive(&ours);
    let same = |file: &std::fs::File| {
        let about = file.metadata().unwrap();
        (about.dev(), about.ino())
    };
    assert_eq!(same(&back), same(&file));
    // None waits any more.
    let none = errands.take(socket, place, control).unwrap_err();
    assert_eq!(none.kind(), ErrorKind::WouldBlock);
    end(&errands);
}

/// A message with room for one descriptor, at `io` and `control`.
fn message(io: &mut libc::iovec, control: &mut [u64; 3]) -> libc::msghdr {
    // SAFETY: a zeroed message is a valid one, and names nothing.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = io;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = std::mem::size_of_val(control);
    message
}

fn send(socket: &std::os::unix::net::UnixDatagram, file: i32) {
    let mut byte = 0u8;
    let mut io = libc::iovec {
        iov_base: std::ptr::from_mut(&mut byte).cast(),
        iov_len: 1,
    };
    let mut control = [0u64; 3];
    let message = message(&mut io, &mut control);
    // SAFETY: the message's parts live for the call, and its control has room for a descriptor.
    unsafe {
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(4) as usize;
        libc::CMSG_DATA(header).cast::<i32>().write_unaligned(file);
        assert_eq!(libc::sendmsg(socket.as_raw_fd(), &message, 0), 1);
    }
}

fn receive(socket: &std::os::unix::net::UnixDatagram) -> std::fs::File {
    use std::os::fd::FromRawFd;
    let mut byte = 0u8;
    let mut io = libc::iovec {
        iov_base: std::ptr::from_mut(&mut byte).cast(),
        iov_len: 1,
    };
    let mut control = [0u64; 3];
    let mut message = message(&mut io, &mut control);
    // SAFETY: as in `send`; the descriptor that came is this function's own.
    unsafe {
        let got = libc::recvmsg(socket.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC);
        assert_eq!(got, 1);
        let header = libc::CMSG_FIRSTHDR(&message);
        assert!(!header.is_null() && (*header).cmsg_type == libc::SCM_RIGHTS);
        std::fs::File::from_raw_fd(libc::CMSG_DATA(header).cast::<i32>().read_unaligned())
    }
}

/// What the new thread of the test below was answered, and its stack; the word is not 0 until it
/// is gone.
static ANSWERED: AtomicI64 = AtomicI64::new(0);
static ALIVE: AtomicI32 = AtomicI32::new(1);

unsafe extern "C" fn asks_for_its_number(stack: u64) -> ! {
    let on_stack = 0u64;
    let near = stack.wrapping_sub(std::ptr::from_ref(&on_stack) as u64) < 4 * PAGE;
    // SAFETY: plain values. The error's number is in the data of the thread the errand's thread
    // came from, which waits.
    let got = unsafe { libc::syscall(libc::SYS_getppid) };
    let refused = got == -1 && near;
    ANSWERED.store(if refused { 1 } else { -1 }, Ordering::Release);
    loop {
        // SAFETY: ends this thread alone.
        unsafe { libc::syscall(libc::SYS_exit, 0) };
    }
}

#[test]
fn fr49_a_new_thread_has_its_filters_when_its_code_begins() {
    let (errands, place) = started(asks_for_its_number);
    // Loads the call's number, and has getppid() fail.
    let statement = |code, k| Instruction {
        code,
        jt: 0,
        jf: 0,
        k,
    };
    let refuses = [
        statement(0x20, 0),
        Instruction {
            code: 0x15,
            jt: 0,
            jf: 1,
            k: libc::SYS_getppid as u32,
        },
        statement(0x06, 0x0005_0000 | libc::EPERM as u32),
        statement(0x06, 0x7fff_0000),
    ];
    let passes = [statement(0x06, 0x7fff_0000)];
    errands.filters(&[], &[&passes, &refuses], place).unwrap();
    let stack = room(16 * PAGE, libc::PROT_READ | libc::PROT_WRITE) + 16 * PAGE;
    let flags = libc::CLONE_VM
        | libc::CLONE_FS
        | libc::CLONE_FILES
        | libc::CLONE_SIGHAND
        | libc::CLONE_THREAD
        | libc::CLONE_SYSVSEM
        | libc::CLONE_CHILD_CLEARTID;
    let word = ALIVE.as_ptr() as u64;
    // The last two of clone()'s arguments are the other way round on ARM64.
    let last = if cfg!(target_arch = "x86_64") {
        [word, 0]
    } else {
        [0, word]
    };
    let made = errands
        .call(
            libc::SYS_clone,
            [flags as u64, stack, 0, last[0], last[1], 0],
        )
        .unwrap();
    assert!(made > 0, "its id is the call's result");
    while ALIVE.load(Ordering::Acquire) != 0 {
        // SAFETY: the word is a static's; the host's kernel wakes who waits on it as the thread
        // ends, with the shared kind of a wake.
        unsafe {
            libc::syscall(
                libc::SYS_futex,
                ALIVE.as_ptr(),
                libc::FUTEX_WAIT,
                1,
                std::ptr::null::<libc::timespec>(),
            )
        };
    }
    assert_eq!(ANSWERED.load(Ordering::Acquire), 1);
    // The thread that made it has no filter of these, and goes on.
    assert!(errands.call(libc::SYS_getppid, [0; 6]).is_ok());
    end(&errands);
}

/// Its process is stopped next: what was asked is done, and nothing is asked of it that nobody would do.
#[test]
fn nfr5_a_thread_whose_errands_ended_is_waited_for_by_nobody() {
    let (errands, _) = started(none);
    let at = room(PAGE, libc::PROT_READ | libc::PROT_WRITE);
    let first = [at, PAGE, libc::PROT_READ as u64, 0, 0, 0];
    // SAFETY: mapped just now for this test, to read and write.
    unsafe { (at as *mut u8).write_volatile(7) };
    errands
        .later(
            libc::SYS_madvise,
            [at, PAGE, libc::MADV_DONTNEED as u64, 0, 0, 0],
        )
        .unwrap();
    errands.end();
    // SAFETY: as above.
    assert_eq!(unsafe { (at as *const u8).read_volatile() }, 0);
    for error in [
        errands.call(libc::SYS_mprotect, first).unwrap_err(),
        errands.later(libc::SYS_mprotect, first).unwrap_err(),
        errands.done().unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    }
    errands.leave(0);
    assert!(errands.idle());
}

/// A process whose first thread waits in a call of the host's that nothing but a kill breaks off is told to
/// part: it is gone once it is killed, however long that wait would be, and its memory is still there.
#[test]
fn nfr5_a_process_that_was_killed_leaves_its_memory() {
    use std::os::unix::fs::FileExt;
    const LONG: libc::timespec = libc::timespec {
        tv_sec: 600,
        tv_nsec: 0,
    };
    let starting = starting();
    let (errands, theirs) = Errands::new().unwrap();
    let place = room(PAGES_LEN as u64, libc::PROT_NONE);
    let own = room(PAGE, libc::PROT_READ | libc::PROT_WRITE);
    // SAFETY: the new process has a copy of this one's memory and makes nothing but calls to the host.
    let first = unsafe { libc::fork() };
    if first == 0 {
        // SAFETY: as above; the room is this process's alone.
        unsafe {
            (own as *mut u8).write_volatile(1);
            errands::hold_signals();
            if errands::map(&theirs.pages, place, none).is_err()
                || errands::begin(place, theirs.answers.as_raw_fd()).is_err()
            {
                libc::_exit(1);
            }
            // The child has this memory until it ends, and this thread waits for that (TASK_KILLABLE).
            let flags = libc::CLONE_VM | libc::CLONE_VFORK | libc::SIGCHLD;
            let stack = room(16 * PAGE, libc::PROT_READ | libc::PROT_WRITE) + 16 * PAGE;
            libc::clone(sleeps, stack as *mut _, flags, own as *mut _);
            libc::_exit(2);
        }
    }
    extern "C" fn sleeps(own: *mut libc::c_void) -> libc::c_int {
        // SAFETY: a page of this process's, and plain values. It ends with the one that made it.
        unsafe {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            own.cast::<u8>().write_volatile(7);
            libc::nanosleep(&LONG, std::ptr::null_mut());
        }
        0
    }
    assert!(first > 0);
    drop(theirs);
    drop(starting);
    let memory = std::fs::File::open(format!("/proc/{first}/mem")).unwrap();
    let byte = || {
        let mut byte = [0];
        memory.read_exact_at(&mut byte, own).map(|()| byte[0])
    };
    while byte().unwrap() != 7 {
        std::thread::yield_now();
    }

    assert!(errands.parted(true).is_none(), "nobody asked for it");
    // What was asked before and fails is no reason to have none.
    errands.later(libc::SYS_close, [u64::MAX; 6]).unwrap();
    errands.part(0);
    let keeps = errands.parted(true).unwrap().unwrap();
    assert!(errands.parted(true).is_none(), "it is said once");
    assert!(errands.call(libc::SYS_getppid, [0; 6]).is_err());
    let ended = |pid| {
        let mut how = 0;
        // SAFETY: a child of this process's, and room for how it ended.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
            assert_eq!(libc::waitpid(pid, &mut how, 0), pid);
        }
        libc::WIFSIGNALED(how) && libc::WTERMSIG(how) == libc::SIGKILL
    };
    assert!(ended(first));
    assert_eq!(byte().unwrap(), 7);
    assert!(ended(keeps));
    // Its memory goes with the last, which is the one that slept: it was killed as its parent ended.
    while byte().is_ok() {
        std::thread::yield_now();
    }
}
