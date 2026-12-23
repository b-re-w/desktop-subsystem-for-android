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

/// A thread that carries out orders, and where its pages are.
fn started(begins: errands::Begins) -> (Errands, u64) {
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
    // More than the page holds go in parts.
    for _ in 0..ORDERS_MOST {
        errands.later(libc::SYS_mprotect, protect(none)).unwrap();
    }
    errands.later(libc::SYS_mprotect, protect(both)).unwrap();
    errands.done().unwrap();
    assert!(writable());
    end(&errands);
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
    errands.filters(&[&passes, &refuses], place).unwrap();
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
