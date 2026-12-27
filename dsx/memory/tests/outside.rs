//! A process's private memory is changed from outside: what its threads meet there, and what is left of
//! that when the pages move.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use dsx_memory::outside::{offer, Outside};
use dsx_memory::PAGE;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicI64, AtomicPtr, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const PAGES: u64 = 64;

/// What the other process is to do next.
const READ: u64 = 1;
const WRITE: u64 = 2;
/// Has the host's kernel write a byte, for a call.
const CALL: u64 = 3;
/// Moves a page as an address space does: what was there stays an empty mapping.
const MOVE: u64 = 4;
const END: u64 = 5;

/// What the two processes tell each other in.
#[repr(C)]
#[derive(Default)]
struct Told {
    /// The descriptor the other process offers, or its error below 0; 0 before.
    offered: AtomicI64,
    /// Whether that changes the right to write too.
    protects: AtomicU64,
    /// The other process has closed it once this is not 0.
    taken: AtomicU64,
    turn: AtomicU64,
    what: AtomicU64,
    at: AtomicU64,
    value: AtomicU64,
    done: AtomicU64,
    result: AtomicI64,
    /// How many faults there were, how many of them are dealt with, and what the last was.
    faults: AtomicU64,
    dealt: AtomicU64,
    signal: AtomicU64,
    fault_at: AtomicU64,
    /// The processor's own word for what was tried.
    how: AtomicU64,
}

static TOLD: AtomicPtr<Told> = AtomicPtr::new(std::ptr::null_mut());

fn until(it: &AtomicU64, value: u64) {
    while it.load(Ordering::Acquire) != value {
        // SAFETY: plain values.
        unsafe { libc::usleep(100) };
    }
}

fn shared(len: usize, flags: libc::c_int) -> *mut libc::c_void {
    let both = libc::PROT_READ | libc::PROT_WRITE;
    let flags = flags | libc::MAP_ANONYMOUS;
    // SAFETY: new memory, wherever the host chooses.
    let at = unsafe { libc::mmap(std::ptr::null_mut(), len, both, flags, -1, 0) };
    assert_ne!(at, libc::MAP_FAILED, "{}", Error::last_os_error());
    at
}

/// The processor's word for a fault: the error code of x86-64's page fault (its number above), ARM64's
/// syndrome.
fn how(context: *mut libc::c_void) -> u64 {
    // SAFETY: the handler's own frame, laid out as the host's kernel does.
    unsafe {
        let machine = &(*context.cast::<libc::ucontext_t>()).uc_mcontext;
        #[cfg(target_arch = "x86_64")]
        {
            let word = |at: libc::c_int| machine.gregs[at as usize] as u64;
            word(libc::REG_TRAPNO) << 32 | word(libc::REG_ERR)
        }
        #[cfg(target_arch = "aarch64")]
        {
            const RECORDS: usize = 288;
            const ESR: u32 = 0x4553_5201;
            let mut at = std::ptr::from_ref(machine).cast::<u8>().add(RECORDS);
            loop {
                let [kind, len] = at.cast::<[u32; 2]>().read();
                match kind {
                    ESR => return at.add(8).cast::<u64>().read(),
                    0 => return 0,
                    _ => at = at.add(len as usize),
                }
            }
        }
    }
}

extern "C" fn fault(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: set before the handler was, and there for the process's life; the handler's own siginfo.
    let (told, at) = unsafe { (&*TOLD.load(Ordering::Relaxed), (*info).si_addr() as u64) };
    told.signal.store(signal as u64, Ordering::Relaxed);
    told.fault_at.store(at, Ordering::Relaxed);
    told.how.store(how(context), Ordering::Relaxed);
    let this = told.faults.fetch_add(1, Ordering::Release) + 1;
    until(&told.dealt, this);
}

/// The other process: a copy of this one with one thread, which makes only calls.
unsafe fn other(told: &Told) -> ! {
    // SAFETY: plain values, and structures of this frame; zero is a value of them.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_flags = libc::SA_SIGINFO;
        action.sa_sigaction = fault as *const () as usize;
        libc::sigaction(libc::SIGBUS, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGSEGV, &action, std::ptr::null_mut());
    }
    let offered = offer();
    let said = match &offered {
        Ok(it) => {
            told.protects
                .store(u64::from(it.protects()), Ordering::Relaxed);
            i64::from(it.descriptor().as_raw_fd())
        }
        Err(error) => -i64::from(error.raw_os_error().unwrap_or(libc::EIO)),
    };
    told.offered.store(said, Ordering::Release);
    until(&told.taken, 1);
    drop(offered);
    told.taken.store(2, Ordering::Release);
    for turn in 1.. {
        until(&told.turn, turn);
        let at = told.at.load(Ordering::Relaxed);
        let value = told.value.load(Ordering::Relaxed);
        let byte = at as *mut u8;
        // SAFETY: the addresses are of the memory that is looked at here, which nothing else has.
        let result = unsafe {
            match told.what.load(Ordering::Relaxed) {
                READ => i64::from(byte.read_volatile()),
                WRITE => {
                    byte.write_volatile(value as u8);
                    0
                }
                CALL => match libc::syscall(libc::SYS_getrandom, byte, 1, 0) {
                    0.. => 0,
                    _ => -i64::from(*libc::__errno_location()),
                },
                MOVE => {
                    let how = libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED | libc::MREMAP_DONTUNMAP;
                    let (page, to) = (PAGE as usize, value as *mut libc::c_void);
                    match libc::mremap(byte.cast(), page, page, how, to) {
                        libc::MAP_FAILED => -i64::from(*libc::__errno_location()),
                        _ => 0,
                    }
                }
                _ => libc::_exit(0),
            }
        };
        told.result.store(result, Ordering::Relaxed);
        told.done.store(turn, Ordering::Release);
    }
    unreachable!()
}

/// What became of what the other process was to do.
#[derive(Debug, PartialEq, Eq)]
enum Became {
    Done(i64),
    /// It met a fault: the signal, where, and whether it was for a write.
    Fault(i32, u64, bool),
}

struct Other {
    pid: libc::pid_t,
    told: &'static Told,
    memory: std::fs::File,
}

impl Other {
    /// The other process, and what it offers.
    fn start() -> (Self, Result<OwnedFd>) {
        let told = shared(PAGE as usize, libc::MAP_SHARED).cast::<Told>();
        // SAFETY: new zeros, which are a value of it, and nothing takes them away.
        let told: &'static Told = unsafe { &*told };
        TOLD.store(std::ptr::from_ref(told).cast_mut(), Ordering::Relaxed);
        // SAFETY: the copy makes only calls and touches memory of its own.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "{}", Error::last_os_error());
        if pid == 0 {
            // SAFETY: as above.
            unsafe { other(told) };
        }
        let memory = std::fs::File::open(format!("/proc/{pid}/mem")).unwrap();
        let other = Self { pid, told, memory };
        other.wait(|| told.offered.load(Ordering::Acquire) != 0);
        let offered = told.offered.load(Ordering::Relaxed);
        let taken = match offered {
            1.. => other.take(offered as RawFd),
            error => Err(Error::from_raw_os_error(-error as i32)),
        };
        told.taken.store(1, Ordering::Release);
        other.wait(|| told.taken.load(Ordering::Acquire) == 2);
        (other, taken)
    }

    /// Its descriptor `number`, taken as the kernel's process does.
    fn take(&self, number: RawFd) -> Result<OwnedFd> {
        // SAFETY: plain values; each call makes a descriptor, which is this function's own.
        unsafe {
            let process = libc::syscall(libc::SYS_pidfd_open, self.pid, 0);
            assert!(process >= 0, "{}", Error::last_os_error());
            let process = OwnedFd::from_raw_fd(process as RawFd);
            match libc::syscall(libc::SYS_pidfd_getfd, process.as_raw_fd(), number, 0) {
                made @ 0.. => Ok(OwnedFd::from_raw_fd(made as RawFd)),
                _ => Err(Error::last_os_error()),
            }
        }
    }

    fn wait(&self, is: impl Fn() -> bool) {
        let since = Instant::now();
        while !is() {
            assert!(
                since.elapsed() < Duration::from_secs(20),
                "the other process does nothing"
            );
            // SAFETY: plain values.
            let ended = unsafe { libc::waitpid(self.pid, std::ptr::null_mut(), libc::WNOHANG) };
            assert_eq!(ended, 0, "the other process ended");
            std::thread::sleep(Duration::from_micros(100));
        }
    }

    fn became(&self) -> Became {
        let told = self.told;
        let done = || told.done.load(Ordering::Acquire) == told.turn.load(Ordering::Relaxed);
        let faulted = || told.faults.load(Ordering::Acquire) != told.dealt.load(Ordering::Relaxed);
        self.wait(|| done() || faulted());
        if !faulted() {
            return Became::Done(told.result.load(Ordering::Relaxed));
        }
        let how = told.how.load(Ordering::Relaxed);
        println!("the processor's word for the fault: {how:#x}");
        let write = if cfg!(target_arch = "x86_64") {
            assert_eq!(how >> 32, 14, "a page fault");
            how & 2 != 0
        } else {
            assert_eq!(how >> 26, 0x24, "a data abort of a program's");
            // A page that is not there, or a right that is not.
            assert!(matches!(how & 0x3c, 0x4 | 0xc), "{how:#x}");
            how & 1 << 6 != 0
        };
        let at = told.fault_at.load(Ordering::Relaxed);
        Became::Fault(told.signal.load(Ordering::Relaxed) as i32, at, write)
    }

    fn ask(&self, what: u64, at: u64, value: u64) -> Became {
        let told = self.told;
        told.what.store(what, Ordering::Relaxed);
        told.at.store(at, Ordering::Relaxed);
        told.value.store(value, Ordering::Relaxed);
        told.turn.fetch_add(1, Ordering::Release);
        self.became()
    }

    /// The fault was dealt with: the thread tries again.
    fn again(&self) -> Became {
        self.told.dealt.fetch_add(1, Ordering::Release);
        self.became()
    }

    /// Writes from here as the kernel's process does.
    fn write(&self, at: u64, bytes: &[u8]) -> Result<()> {
        let part = |at: *mut libc::c_void| libc::iovec {
            iov_base: at,
            iov_len: bytes.len(),
        };
        let from = part(bytes.as_ptr().cast_mut().cast());
        let to = part(at as *mut libc::c_void);
        // SAFETY: the call reads `bytes` and writes only the other process's memory.
        match unsafe { libc::process_vm_writev(self.pid, &from, 1, &to, 1, 0) } {
            wrote if wrote == bytes.len() as isize => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    }

    fn read(&self, at: u64) -> Result<u8> {
        let mut byte = [0];
        self.memory.read_exact_at(&mut byte, at)?;
        Ok(byte[0])
    }

    /// How many mappings it has among the pages from `at`.
    fn mappings(&self, at: u64) -> usize {
        let maps = std::fs::read_to_string(format!("/proc/{}/maps", self.pid)).unwrap();
        (maps.lines())
            .filter_map(|line| line.split_once(' ')?.0.split_once('-'))
            .map(|(from, to)| [from, to].map(|it| u64::from_str_radix(it, 16).unwrap()))
            .filter(|&[from, to]| from < at + PAGES * PAGE && to > at)
            .count()
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        // SAFETY: this test's own child, which nobody waited for.
        unsafe {
            libc::kill(self.pid, libc::SIGKILL);
            libc::waitpid(self.pid, std::ptr::null_mut(), 0);
        }
    }
}

/// What each fault is told as, and that it ends once the page is as it is to be, on this host's
/// processor. Where the host has no such thing, that is said, and nothing else is looked at.
#[test]
fn nfr1_a_process_meets_what_was_done_to_its_memory_from_outside() {
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
    let kernel = kernel.trim_ascii_end();
    let fresh = libc::MAP_PRIVATE | libc::MAP_NORESERVE;
    let at = shared((PAGES * PAGE) as usize, fresh) as u64;
    let to = shared((PAGES * PAGE) as usize, fresh) as u64;
    let page = |index: u64| at + index * PAGE;
    let (other, offered) = Other::start();
    let offered = match offered {
        Ok(offered) => offered,
        Err(why) => {
            println!(
                "Linux {kernel} does not let a process's memory be changed from outside: {why}"
            );
            return;
        }
    };

    // Nobody but who has the descriptor gets to it: it goes at an exec, and by its name nothing opens.
    // SAFETY: plain values.
    let flags = unsafe { libc::fcntl(offered.as_raw_fd(), libc::F_GETFD) };
    assert_eq!(flags, libc::FD_CLOEXEC);
    let named = format!("/proc/self/fd/{}", offered.as_raw_fd());
    let opened = std::fs::File::open(&named);
    println!("opened by its name: {opened:?}");
    assert!(opened.is_err());
    let left = std::fs::read_dir(format!("/proc/{}/fd", other.pid)).unwrap();
    for entry in left.flatten() {
        let what = std::fs::read_link(entry.path()).unwrap();
        assert!(!what.to_string_lossy().contains("userfaultfd"), "{what:?}");
    }

    let memory = Outside::of(
        offered,
        other.told.protects.load(Ordering::Relaxed) != 0,
        false,
    );
    println!(
        "Linux {kernel}: pages from outside, the right to write {}",
        if memory.protects() { "too" } else { "not" }
    );
    memory.look_after(at, PAGES * PAGE).unwrap();

    // A page that is not there, read and written.
    let bus = |at, write| Became::Fault(libc::SIGBUS, at, write);
    assert_eq!(other.ask(READ, page(1) + 5, 0), bus(page(1) + 5, false));
    memory.zeros(page(1), PAGE).unwrap();
    assert_eq!(other.again(), Became::Done(0));
    assert_eq!(other.ask(WRITE, page(1) + 5, 7), Became::Done(0));
    assert_eq!(other.read(page(1) + 5).unwrap(), 7);
    assert_eq!(other.ask(WRITE, page(2) + 9, 8), bus(page(2) + 9, true));
    memory.put(page(2), &[3; PAGE as usize], true).unwrap();
    assert_eq!(other.again(), Became::Done(0));
    let both = [other.read(page(2) + 9), other.read(page(2) + 8)];
    assert_eq!(both.map(Result::unwrap), [8, 3]);
    // What is there is never replaced.
    let there = memory.zeros(page(2), PAGE).unwrap_err();
    assert_eq!(there.raw_os_error(), Some(libc::EEXIST));
    // Many at once, and still one mapping.
    memory.zeros(page(10), 20 * PAGE).unwrap();
    assert_eq!(other.ask(WRITE, page(29), 1), Became::Done(0));
    assert_eq!(other.mappings(at), 1);

    // The host's kernel finds no page either, in a call and from here.
    let refused = Became::Done(-i64::from(libc::EFAULT));
    assert_eq!(other.ask(CALL, page(3), 0), refused);
    assert!(other.read(page(3)).is_err());
    assert!(other.write(page(3), &[1]).is_err());
    assert_eq!(other.ask(READ, page(3), 0), bus(page(3), false));
    memory.zeros(page(3), PAGE).unwrap();
    assert_eq!(other.again(), Became::Done(0));

    // A page that may not be written.
    if memory.protects() {
        memory.writable(page(1), 2 * PAGE, false).unwrap();
        assert_eq!(other.ask(READ, page(1) + 5, 0), Became::Done(7));
        assert_eq!(other.ask(CALL, page(1), 0), refused);
        // From here it is as for the process: whoever writes there gives the right first.
        println!("written from here: {:?}", other.write(page(1), &[1]));
        assert_eq!(other.read(page(1)).unwrap(), 0);
        assert_eq!(other.ask(WRITE, page(1) + 5, 9), bus(page(1) + 5, true));
        assert_eq!(other.mappings(at), 1);
        memory.writable(page(1), 2 * PAGE, true).unwrap();
        assert_eq!(other.again(), Became::Done(0));
        assert_eq!(other.ask(READ, page(1) + 5, 0), Became::Done(9));
        assert_eq!(other.ask(READ, page(2) + 9, 0), Became::Done(8));
        memory.put(page(4), &[4; PAGE as usize], false).unwrap();
        assert_eq!(other.ask(WRITE, page(4), 5), bus(page(4), true));
        memory.writable(page(4), PAGE, true).unwrap();
        assert_eq!(other.again(), Became::Done(0));
    }

    // A page that moves. Where it was, a touch is a fault as before; where it is, nobody looks after it
    // until that is asked for.
    assert_eq!(other.ask(MOVE, page(2), to), Became::Done(0));
    assert_eq!(other.ask(READ, to + 9, 0), Became::Done(8));
    assert_eq!(other.ask(READ, page(2), 0), bus(page(2), false));
    memory.zeros(page(2), PAGE).unwrap();
    assert_eq!(other.again(), Became::Done(0));
    assert!(memory.zeros(to + PAGE, PAGE).is_err());
    memory.look_after(to, 2 * PAGE).unwrap();
    assert_eq!(other.ask(READ, to + 9, 0), Became::Done(8));
    assert_eq!(other.ask(WRITE, to + PAGE, 1), bus(to + PAGE, true));
    memory.zeros(to + PAGE, PAGE).unwrap();
    assert_eq!(other.again(), Became::Done(0));
    if memory.protects() {
        memory.writable(to, PAGE, false).unwrap();
        assert_eq!(other.ask(WRITE, to + 9, 6), bus(to + 9, true));
        memory.writable(to, PAGE, true).unwrap();
        assert_eq!(other.again(), Became::Done(0));
        // One that may not be written when it moves may be at its new place, until that is said again.
        memory.writable(page(1), PAGE, false).unwrap();
        assert_eq!(other.ask(MOVE, page(1), to + 2 * PAGE), Became::Done(0));
        let moved = other.ask(WRITE, to + 2 * PAGE, 1);
        println!("written where it moved to: {moved:?}");
        assert_eq!(moved, Became::Done(0));
        memory.look_after(to + 2 * PAGE, PAGE).unwrap();
        memory.writable(to + 2 * PAGE, PAGE, false).unwrap();
        let again = other.ask(WRITE, to + 2 * PAGE, 2);
        assert_eq!(again, bus(to + 2 * PAGE, true));
        memory.writable(to + 2 * PAGE, PAGE, true).unwrap();
        assert_eq!(other.again(), Became::Done(0));
    }
    let told = other.told;
    told.what.store(END, Ordering::Relaxed);
    told.turn.fetch_add(1, Ordering::Release);
}
