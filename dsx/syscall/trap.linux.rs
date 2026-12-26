//! A guest thread's calls on Linux, caught as SIGSYS on the thread itself.
//!
//! Every thread of a guest process has the filter of [`crate::pass::filter`]. A call it does not
//! let run raises SIGSYS, whose handler runs on the thread's own signal stack. The handler and
//! the stack are in the host's own pages, which the guest's kernel set aside in the process's
//! memory map (`[host]`) and gives the guest nothing in. The handler reads the call from the
//! signal's frame and decides it with the list and the process's table of passed descriptors
//! ([`crate::pass::List::decide`]): the host's kernel carries it out right there, or the guest's
//! kernel gets it over the thread's channel ([`super::carry_out`]), and the frame takes what the
//! kernel answers. The guest's kernel also gets a call for which the host's did not find the
//! program's memory. Returning from the handler runs the guest's code on with that frame.
//!
//! The same handler takes the thread in when the guest's kernel wants it while its code runs
//! (a signal for the guest, a stop): the kernel's process sends the thread the host signal
//! [`Process::kick`]. A passed call that may wait is made from this handler, with that signal let in
//! for the call alone (`open_call.linuxX64.rs`). One the signal broke off is handed to the guest's
//! kernel as the call it is, so the kernel delivers its own signals and restarts the call as Linux
//! would.
//!
//! The guest's code keeps its own thread pointer where the processor has it (FS on x86-64,
//! TPIDR_EL0 on ARM64). The handler is host code that uses the host's, so it puts the host's there
//! before anything else and the guest's back last.
//!
//! A thread is entered with [`enter`]: it raises the kick on itself, and the handler asks the
//! kernel for the thread's first registers. When the kernel ends the thread, the handler puts back
//! the registers [`enter`] had and returns there.
//!
//! What only one processor has (its registers, their place in a signal's frame, its exceptions) is
//! in the file of that processor, `trap.linuxX64.rs` or `trap.linuxArm64.rs`, the same names in each.

#[cfg(target_arch = "x86_64")]
#[path = "open_call.linuxX64.rs"]
mod open_call;
#[cfg(target_arch = "aarch64")]
#[path = "open_call.linuxArm64.rs"]
mod open_call;

use super::{carry_out, After, Thread};
use crate::channel::{Call, Channel, Frame, Request, Socket, OWN_DESCRIPTOR};
use crate::pass::{
    Decision, Descriptors, Instruction, List, Narrowed, Route, IOCTL, NARROWED_WORDS,
    NARROWING_MOST, READ_AT, WRITE_AT,
};
use std::io::{Error, Result, Write};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;

#[cfg(target_arch = "aarch64")]
#[path = "trap.linuxArm64.rs"]
mod cpu;
#[cfg(target_arch = "x86_64")]
#[path = "trap.linuxX64.rs"]
mod cpu;

#[cfg(target_arch = "aarch64")]
pub use cpu::sve_length;
use cpu::{raw, THIS};

/// What the host process does with the memory of the guest process, which the trap needs while a
/// thread waits for the kernel: the process's address space follows the kernel's changes, and the
/// kernel's own memory holds what it asks to have written or read.
pub trait Memory: Sync {
    /// Applies the changes the kernel queued for the process's address space.
    fn apply(&self) -> bool;
    /// Lets go of the whole address space, and takes changes from the queue in `changes_pages`
    /// pages from `changes_at` of the kernel's memory from now on.
    fn renew(&self, changes_at: u64, changes_pages: u64) -> bool;
    /// A futex's operation on the word at `address` of the process, or a compare and exchange,
    /// and what the word held before; `None` when no page the process may write is there.
    fn word(&self, address: u64, op: u32, operand: u32, expected: u32) -> Option<u32>;
    /// Has the process keep none of its own pages at the `len` bytes from `address`, where the
    /// kernel has it map something of the host's next.
    fn make_way(&self, address: u64, len: u64) -> bool;
    /// Reads `bytes.len()` bytes at `at` of the kernel's memory.
    fn read_kernel(&self, at: u64, bytes: &mut [u8]) -> bool;
    /// Writes `bytes` at `at` of the kernel's memory.
    fn write_kernel(&self, at: u64, bytes: &[u8]) -> bool;
}

/// What the host process gives the trap once, before the first guest thread runs.
pub struct Setup {
    /// The calls that pass.
    pub list: List,
    /// The host process's own pages in the guest process: the handler, and everything it calls.
    /// The guest's kernel set them aside in the process's memory map, as `[host]`, and gives the
    /// guest nothing there. A call made from anywhere else is the guest's.
    pub host: Range<u64>,
    /// The process's table of passed descriptors, [`crate::pass::DESCRIPTORS_LEN`] bytes the
    /// kernel's process writes, mapped for reading here for as long as the process lives.
    pub descriptors: *const u8,
    /// The process's socket to the kernel's process, which descriptors come over.
    pub socket: i32,
    /// Where the process says why it cannot go on: a descriptor of its own, since the guest's
    /// descriptors take the numbers a program's output has.
    pub report: i32,
    /// The process's bell, where somebody writes down what a process was doing that cannot go
    /// on: its kernel's process hears of it there, and ends it. -1 where nobody does.
    pub bell: i32,
    pub memory: &'static dyn Memory,
}

// SAFETY: the table is mapped for the process's whole life and only read through atomics.
unsafe impl Send for Setup {}
// SAFETY: as above.
unsafe impl Sync for Setup {}

/// The trap of the one guest process this host process is.
pub struct Process {
    setup: Setup,
    /// The host signal that takes a guest thread to the kernel while its code runs.
    kick: i32,
    /// What the trap has to know of the processor.
    cpu: cpu::Host,
    /// The calls narrowed on every thread of the process ([`Narrowed`]).
    narrowed: [AtomicU64; NARROWED_WORDS],
    narrowed_all: AtomicBool,
    /// The host's number of the guest's descriptor 0 ([`guests_from`]).
    guests_from: u64,
}

static PROCESS: OnceLock<Process> = OnceLock::new();

impl Process {
    /// The trap, once [`prepare`] made it.
    pub fn get() -> Option<&'static Process> {
        PROCESS.get()
    }

    /// The host signal the kernel's process sends a thread to take it to the kernel.
    pub fn kick(&self) -> i32 {
        self.kick
    }

    fn descriptors(&self) -> Descriptors<'static> {
        // SAFETY: `Setup::descriptors` is mapped for the process's life, aligned to its page, and
        // written only through the table's atomics by the kernel's process.
        unsafe { Descriptors::at(self.setup.descriptors.cast_mut()) }
    }

    /// `call`, which passes, with the host's number of the guest's descriptor that it names.
    fn at_host(&self, mut call: Call, route: &Route) -> Call {
        if let Route::Descriptor { argument, .. } = route {
            call.arguments[*argument] += self.guests_from;
        }
        call
    }

    fn narrowed(&self, thread: &Narrowed) -> Narrowed {
        let words = std::array::from_fn(|index| self.narrowed[index].load(Ordering::Acquire));
        let mut all = Narrowed::from_words(words, self.narrowed_all.load(Ordering::Acquire));
        all.add_all(thread);
        all
    }
}

/// Makes the process's trap: the handlers of SIGSYS and of the kick, and the first filter on every
/// thread the process has and will have. Called once, before the first guest thread is entered.
pub fn prepare(setup: Setup) -> Result<&'static Process> {
    let program = crate::pass::filter(&setup.list, THIS, &setup.host)?;
    let process = Process {
        setup,
        kick: kick_signal(),
        cpu: cpu::Host::new(),
        narrowed: Default::default(),
        narrowed_all: AtomicBool::new(false),
        guests_from: allow_descriptors()?,
    };
    let process = match PROCESS.set(process) {
        Ok(()) => PROCESS.get().expect("set just now"),
        Err(_) => return Err(Error::other("the process's trap is made once")),
    };
    // The restart is for ARM64, whose host kernel looks at the first argument of a call that
    // raises SIGSYS as if it were a result: with it, it leaves one that reads as -ERESTARTSYS.
    cpu::handle(libc::SIGSYS, on_sigsys, cfg!(target_arch = "aarch64"))?;
    cpu::handle(process.kick, on_kick, true)?;
    for signal in FAULTS {
        cpu::handle(signal, on_fault, false)?;
    }
    crate::pass::install(&program, true)?;
    Ok(process)
}

/// Lets the process have as many descriptors as the host allows it, and says where the guest's begin
/// ([`guests_from`]).
pub fn allow_descriptors() -> Result<u64> {
    let limit = descriptors_allowed()?;
    if limit.rlim_cur < limit.rlim_max {
        // A process may raise its own limit up to the hard one without any privilege.
        let raised = libc::rlimit {
            rlim_cur: limit.rlim_max,
            rlim_max: limit.rlim_max,
        };
        // Where it cannot, the host refuses the guest's descriptors, and they do not pass.
        // SAFETY: `raised` is a whole rlimit of this frame's.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) };
    }
    Ok(from(limit.rlim_max))
}

/// Where the guest's descriptors are among a guest process's: its descriptor `n` that passes is the
/// host's `n` numbers after this one, in that process and in the one that asks here, which starts it.
///
/// The host's kernel gives every new descriptor the lowest number that is free, so the numbers below
/// are the host process's own. Whatever makes one there, this code, a library or a device's driver,
/// has it at a number that no thread of the guest can be given, from the first moment on. The process
/// is given fewer files than there are numbers ([`files_most`]).
pub fn guests_from() -> Result<u64> {
    Ok(from(descriptors_allowed()?.rlim_max))
}

/// The most files to map that a guest process is given at a time, where the guest's descriptors begin
/// at `guests_from`: the rest of its own numbers is for all else that it opens.
pub fn files_most(guests_from: u64) -> u32 {
    u32::try_from(guests_from / 4 * 3).unwrap_or(u32::MAX)
}

fn descriptors_allowed() -> Result<libc::rlimit> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a whole rlimit of this frame's.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok(limit)
}

/// [`guests_from`] of a process that may have `limit` descriptors: as many as may pass, or half of
/// what the host allows when that is fewer than twice as many. A host commonly allows a process no
/// more than 65536, and its kernel gives none at or above the limit.
fn from(limit: u64) -> u64 {
    crate::pass::DESCRIPTORS.min(limit / 2)
}

/// The kick is this many real-time signals past the first one the C library leaves to programs.
const KICK_FROM_RTMIN: i32 = 4;

/// How many bytes a guest thread's signal stack has: the handler, the kernel's answers and a
/// filter it may make. Pages it does not touch take no memory.
pub const SIGNAL_STACK: usize = crate::pass::HOST_THREAD_PAGES as usize * 4096;

/// What a guest thread keeps, at the start of its signal stack, where the handler finds it.
struct State {
    channel: Channel,
    /// The calls narrowed on this thread alone.
    narrowed: Narrowed,
    /// The thread pointer of the guest's code, and of the host's.
    guest_pointer: u64,
    host_pointer: u64,
    /// The thread is about to run guest code for the first time.
    entering: bool,
    /// What the thread keeps of its processor's: the registers and the extended state [`enter`]
    /// had, to go back to when the thread ends. The handler takes no memory from the heap, so
    /// the room is here, in pages that take memory only once touched.
    kept: cpu::Kept,
    /// A socket made for the kernel, which it has taken a descriptor of by its next answer.
    made: Option<i32>,
    after: After,
}

/// Runs a guest thread on the calling host thread, over `channel`, until the kernel ends it.
/// The process's trap is made ([`prepare`]).
///
/// `stack_at` is where the guest's kernel set aside [`SIGNAL_STACK`] bytes of the thread's own
/// host pages in the process's memory map: the handler's stack goes there, and nowhere the guest
/// may have anything. Whatever the process kept there before goes; when the thread ends, the
/// pages keep an empty mapping that takes no memory, so the addresses are never free for
/// something else of the host's to land on.
pub fn enter(channel: Channel, stack_at: u64) -> After {
    let Some(process) = Process::get() else {
        return After::Lost("the process has no trap");
    };
    // SAFETY: a new private mapping at the pages the guest's kernel keeps for this thread alone.
    let stack = unsafe {
        libc::mmap(
            stack_at as *mut libc::c_void,
            SIGNAL_STACK,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED,
            -1,
            0,
        )
    };
    if stack == libc::MAP_FAILED || stack as u64 != stack_at {
        return After::Lost("the host gave no stack for a guest thread's signals");
    }
    let state = stack.cast::<State>();
    // SAFETY: the mapping is fresh, page aligned and far larger than a State.
    unsafe {
        state.write(State {
            channel,
            narrowed: Narrowed::NONE,
            guest_pointer: 0,
            host_pointer: process.cpu.thread_pointer(),
            entering: true,
            kept: cpu::Kept::NEW,
            made: None,
            after: After::Run,
        });
    }
    let alternate = libc::stack_t {
        ss_sp: stack,
        ss_flags: 0,
        ss_size: cpu::HANDLER_STACK,
    };
    // SAFETY: the stack is this thread's own until it is disabled below.
    let after = if unsafe { libc::sigaltstack(&alternate, std::ptr::null_mut()) } != 0 {
        After::Lost("the host refused a guest thread's signal stack")
    } else {
        // The kick takes the thread in: the handler asks for its first registers and runs the
        // guest's code from there, and comes back here when the kernel ends the thread.
        // SAFETY: plain values; the signal is this thread's own.
        unsafe {
            raw(
                libc::SYS_tgkill as u64,
                [
                    libc::getpid() as u64,
                    libc::gettid() as u64,
                    process.kick as u64,
                    0,
                    0,
                    0,
                ],
            )
        };
        let disable = libc::stack_t {
            ss_sp: std::ptr::null_mut(),
            ss_flags: libc::SS_DISABLE,
            ss_size: 0,
        };
        // SAFETY: the handler has returned, and nothing runs on that stack any more.
        unsafe { libc::sigaltstack(&disable, std::ptr::null_mut()) };
        // SAFETY: the state was written above and the handler is done with it.
        unsafe { (*state).after }
    };
    // SAFETY: the state is read no more, and the mapping is this function's own. An empty
    // mapping takes its place, with no memory behind it.
    unsafe {
        std::ptr::drop_in_place(state);
        libc::mmap(
            stack,
            SIGNAL_STACK,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED,
            -1,
            0,
        );
    }
    after
}

/// The thread's state, from the signal stack the handler runs on: `None` on a thread of the host
/// process's own, which has none.
///
/// # Safety
///
/// `context` is the handler's own frame.
unsafe fn state_of(context: *mut libc::c_void) -> Option<&'static mut State> {
    // SAFETY: the caller's contract.
    let context = unsafe { &*context.cast::<libc::ucontext_t>() };
    if context.uc_stack.ss_flags & libc::SS_DISABLE != 0 || context.uc_stack.ss_sp.is_null() {
        return None;
    }
    // SAFETY: a guest thread's signal stack starts with its state ([`enter`]), and the handler
    // is the one code that reaches it while it runs.
    Some(unsafe { &mut *context.uc_stack.ss_sp.cast::<State>() })
}

/// Reads the process's own memory at `at`, wherever that leads: `false` where the code may not
/// read, which raises nothing. The host's kernel reads it, so a page that is not there, one past
/// the end of its file and a word a debugger watches do the handler no harm.
fn read_own(at: u64, bytes: &mut [u8]) -> bool {
    let here = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    let there = libc::iovec {
        iov_base: at as *mut libc::c_void,
        iov_len: bytes.len(),
    };
    // SAFETY: plain call; the host's kernel writes no more than `bytes` holds.
    let own = unsafe { raw(libc::SYS_getpid as u64, [0; 6]) };
    // SAFETY: as above.
    let got = unsafe {
        raw(
            libc::SYS_process_vm_readv as u64,
            [
                own,
                std::ptr::from_ref(&here) as u64,
                1,
                std::ptr::from_ref(&there) as u64,
                1,
                0,
            ],
        )
    };
    got == bytes.len() as u64
}

/// What the handler reaches of one waiting guest thread: its frame and its state.
struct Trapped<'a> {
    process: &'static Process,
    state: &'a mut State,
    context: &'a mut libc::ucontext_t,
}

impl Trapped<'_> {
    /// Whether the host's kernel carries `call` out, by what the guest's kernel passed.
    fn passes(&self, call: &Call) -> bool {
        self.process.setup.list.decide(
            THIS,
            call.number,
            &call.arguments,
            &self.process.descriptors(),
            &self.process.narrowed(&self.state.narrowed),
        ) == Decision::Host
    }

    /// Carries `call` out on the host when it passes. When it does not, when the host's kernel did
    /// not find the program's memory, or when the guest's kernel wants the thread, what to tell the
    /// guest's kernel.
    fn judge(&mut self, call: Call) -> Option<Request> {
        if !self.passes(&call) {
            return Some(Request::Syscall(call));
        }
        let Some(entry) = self.process.setup.list.entry(THIS, call.number) else {
            return Some(Request::Syscall(call));
        };
        let right = match entry.route {
            Route::Descriptor { right, .. } => right,
            Route::Host => 0,
        };
        let mut made = self.process.at_host(call, &entry.route);
        let mut until = 0;
        // A `timespec` of the host's, which the call reads as it begins.
        let mut end = [0u64; 2];
        if waits_with_a_time(&call) {
            let Some(wait) = TimedWait::of(&call) else {
                return Some(Request::Syscall(call));
            };
            // 0 stands for a wait without a time, and the first nanosecond is over as well.
            until = wait.until.max(1);
            end = [until / NANOSECONDS, until % NANOSECONDS];
            made.arguments[1] = wait.op;
            made.arguments[3] = std::ptr::from_ref(&end) as u64;
            made.arguments[5] = wait.bits;
        }
        // The guest's kernel passed what the call uses, and the host's carries it out.
        let (result, kicked) = if entry.waits {
            self.state.channel.waits_in(&call, self.stack());
            let done = self.open(&made);
            self.state.channel.waits_no_more();
            done
        } else {
            // SAFETY: as above, and no signal of the thread's waits for such a call.
            (unsafe { raw(made.number, made.arguments) }, false)
        };
        std::hint::black_box(&end);
        if entry.waits && result == failed(libc::EINTR) {
            // One with a time goes on to it, or fails with EINTR under any handler; another is
            // made again whole, or fails under a handler that does not ask for that.
            let result = if until != 0 {
                (-ERESTART_RESTARTBLOCK) as u64
            } else {
                (-ERESTARTSYS) as u64
            };
            self.result_is(result);
            return Some(Request::Broke {
                call,
                result,
                until,
            });
        }
        // A request of a device's names more memory than its argument, in a way only the device
        // knows: the guest's kernel could not bring it.
        if (result == failed(libc::EFAULT) && right != IOCTL) || ended_short(&made, right, result) {
            return Some(Request::Syscall(call));
        }
        self.result_is(result);
        // The guest's kernel asked for the thread as the call was over.
        kicked.then_some(Request::Stopped)
    }

    /// Makes `call` on the host with the kick let in for it alone, which breaks it off: it then
    /// fails with EINTR. What it returned, and whether the kick came, which it may have done when
    /// the call was over.
    fn open(&self, call: &Call) -> (u64, bool) {
        let mut words = [0; 7];
        words[0] = call.number;
        words[1..].copy_from_slice(&call.arguments);
        // Every signal is held off again after the call, as in the whole handler.
        let mut masks = [!(1 << (self.process.kick - 1)), !0, 0];
        // SAFETY: the words live until the call returned, and the handler's own stack has room for
        // the kick's, which finds the thread there and touches nothing else.
        let result = unsafe { open_call::dsx_open_call(words.as_ptr(), masks.as_mut_ptr()) };
        (result, masks[2] != 0)
    }
}

/// What a call that a signal broke off returned, as Linux's kernel has it inside: made again, or
/// failed with EINTR under a handler without SA_RESTART.
const ERESTARTSYS: i64 = 512;
/// The same of a wait with a time: gone on with to that time, or failed with EINTR under any
/// handler.
const ERESTART_RESTARTBLOCK: i64 = 516;

const NANOSECONDS: u64 = 1_000_000_000;

/// The most bytes one read or write moves.
const COUNT_MOST: u64 = 0x7fff_f000;

/// What a raw call returns that failed with `error`.
fn failed(error: i32) -> u64 {
    (-i64::from(error)) as u64
}

/// The operation of a futex call without its two flags.
fn futex_command(call: &Call) -> i32 {
    call.arguments[1] as i32 & !(libc::FUTEX_PRIVATE_FLAG | libc::FUTEX_CLOCK_REALTIME)
}

/// Whether `call` waits on a futex, for so long or until some time.
fn waits_with_a_time(call: &Call) -> bool {
    call.number == libc::SYS_futex as u64
        && matches!(
            futex_command(call),
            libc::FUTEX_WAIT | libc::FUTEX_WAIT_BITSET
        )
        && call.arguments[3] != 0
}

/// A futex wait until a moment, which it goes on to when it was broken off.
struct TimedWait {
    /// FUTEX_WAIT_BITSET, whose time is a moment, with the call's flags.
    op: u64,
    bits: u64,
    /// The moment in nanoseconds, on the clock `op` says.
    until: u64,
}

impl TimedWait {
    /// The wait of `call`, or `None` where its time cannot be read or is none: the guest's kernel
    /// brings the one and refuses the other.
    fn of(call: &Call) -> Option<Self> {
        let mut time = [0u8; 16];
        if !read_own(call.arguments[3], &mut time) {
            return None;
        }
        let word = |at: usize| u64::from_ne_bytes(time[at..at + 8].try_into().unwrap_or_default());
        let (seconds, nanoseconds) = (word(0), word(8));
        if i64::try_from(seconds).is_err() || nanoseconds >= NANOSECONDS {
            return None;
        }
        // As far as the host's kernel counts.
        let most = i64::MAX as u64;
        let given = (seconds.saturating_mul(NANOSECONDS))
            .saturating_add(nanoseconds)
            .min(most);
        if futex_command(call) == libc::FUTEX_WAIT_BITSET {
            return Some(Self {
                op: call.arguments[1],
                bits: call.arguments[5],
                until: given,
            });
        }
        if call.arguments[1] as i32 & libc::FUTEX_CLOCK_REALTIME != 0 {
            return None;
        }
        let mut now = [0u64; 2];
        let clock = [
            libc::CLOCK_MONOTONIC as u64,
            std::ptr::from_mut(&mut now) as u64,
            0,
            0,
            0,
            0,
        ];
        // SAFETY: the call writes the two words, a `timespec` of the host's.
        unsafe { raw(libc::SYS_clock_gettime as u64, clock) };
        let now = now[0] * NANOSECONDS + now[1];
        Some(Self {
            op: (libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG) as u64,
            bits: u64::from(u32::MAX),
            until: now.saturating_add(given).min(most),
        })
    }
}

/// Whether passed `call`, by the right `right` or 0 for one without a descriptor, did only the
/// `done` bytes before memory that is not there, where it is to do all it can. Such a call names
/// where it reads or writes, or asks for random bytes, so the guest's kernel makes it once more
/// from its start.
fn ended_short(call: &Call, right: u8, done: u64) -> bool {
    if done as i64 <= 0 {
        return false;
    }
    if call.number == libc::SYS_getrandom as u64 {
        return done < call.arguments[1].min(COUNT_MOST);
    }
    if right != READ_AT && right != WRITE_AT {
        // A stream gives what it has at the time.
        return false;
    }
    let plain = [libc::SYS_pread64 as u64, libc::SYS_pwrite64 as u64].contains(&call.number);
    let asked = if plain {
        Some(call.arguments[2])
    } else {
        parts_length(call.arguments[1], call.arguments[2])
    };
    if asked.is_some_and(|asked| done >= asked.min(COUNT_MOST)) {
        return false;
    }
    if right == WRITE_AT {
        return true;
    }
    // A read that found the file's end is whole: nothing is behind it.
    let mut byte = 0u8;
    let next = [
        call.arguments[0],
        std::ptr::from_mut(&mut byte) as u64,
        1,
        call.arguments[3].wrapping_add(done),
        0,
        0,
    ];
    // SAFETY: the descriptor is the one the call read, and the byte is this function's own.
    let more = unsafe { raw(libc::SYS_pread64 as u64, next) };
    more == 1
}

/// How many bytes the `count` parts at `at` have, each an address and a length.
fn parts_length(at: u64, count: u64) -> Option<u64> {
    const PART: usize = 16;
    let mut parts = [0u8; 32 * PART];
    let (mut length, mut read) = (0u64, 0);
    while read < count {
        let now = (count - read).min(32);
        let parts = &mut parts[..now as usize * PART];
        if !read_own(at + read * PART as u64, parts) {
            return None;
        }
        for part in parts.chunks_exact(PART) {
            let one = u64::from_ne_bytes(part[8..].try_into().unwrap_or_default());
            length = length.saturating_add(one);
        }
        read += now;
    }
    Some(length)
}

impl Thread for Trapped<'_> {
    fn before(&mut self) -> bool {
        if let Some(made) = self.state.made.take() {
            // SAFETY: the socket was made for the kernel, which took its own descriptor of it.
            unsafe { raw(libc::SYS_close as u64, [made as u64, 0, 0, 0, 0, 0]) };
        }
        self.process.setup.memory.apply()
    }

    fn set_result(&mut self, result: u64) {
        self.result_is(result);
    }

    fn frame(&self) -> Frame {
        self.registers()
    }

    fn set_frame(&mut self, frame: &Frame) {
        self.set_registers(frame);
    }

    fn host(&mut self, call: &Call) -> u64 {
        // The guest's kernel maps what the guest asks for itself. This is a device's memory.
        if call.number == libc::SYS_mmap as u64 {
            let [address, len, ..] = call.arguments;
            if !self.process.setup.memory.make_way(address, len) {
                return (-i64::from(libc::ENOMEM)) as u64;
            }
        }
        self.state.channel.waits_in(call, self.stack());
        // SAFETY: the guest's kernel checked the call and asks the host's to carry it out.
        let result = unsafe { raw(call.number, call.arguments) };
        self.state.channel.waits_no_more();
        result
    }

    fn wait(&mut self, call: &Call, place: u64, until: [u64; 2]) -> u64 {
        self.state.channel.waits_in(call, self.stack());
        // A `timespec` of the host's: two words of 64 bits, which the call reads as it begins.
        let mut call = *call;
        if let Some(argument) = usize::try_from(place)
            .ok()
            .and_then(|at| call.arguments.get_mut(at))
        {
            *argument = std::ptr::from_ref(&until) as u64;
        }
        // The guest's kernel, which had the thread make the call, looks at what waits for the
        // thread once it has the result.
        let (result, _) = self.open(&call);
        self.state.channel.waits_no_more();
        std::hint::black_box(&until);
        result
    }

    fn take_descriptor(&mut self, number: u64) -> u64 {
        let guests_from = self.process.guests_from;
        // SAFETY: the socket is the process's own to the kernel's process.
        let received = unsafe { receive_descriptor(self.process.setup.socket) };
        if number == OWN_DESCRIPTOR {
            // Kept among the process's own, for a call the kernel has it make next.
            return match received {
                Ok(got) => got as u64,
                Err(error) => (-i64::from(error)) as u64,
            };
        }
        if number >= guests_from {
            // The process has as many numbers for the guest's as for its own: the descriptor stays
            // the guest kernel's alone.
            if let Ok(got) = received {
                // SAFETY: plain values; `got` is this process's own new descriptor.
                unsafe { raw(libc::SYS_close as u64, [got as u64, 0, 0, 0, 0, 0]) };
            }
            return (-i64::from(libc::EBADF)) as u64;
        }
        match received {
            Ok(got) => {
                // SAFETY: plain values; `got` is this process's own new descriptor.
                let done = unsafe {
                    raw(
                        libc::SYS_dup3 as u64,
                        [
                            got as u64,
                            guests_from + number,
                            libc::O_CLOEXEC as u64,
                            0,
                            0,
                            0,
                        ],
                    )
                };
                // SAFETY: as above.
                unsafe { raw(libc::SYS_close as u64, [got as u64, 0, 0, 0, 0, 0]) };
                if (done as i64) < 0 {
                    done
                } else {
                    0
                }
            }
            Err(error) => (-i64::from(error)) as u64,
        }
    }

    fn narrow(&mut self, narrowed: &Narrowed, all_threads: bool) -> u64 {
        // On the handler's own stack: the handler takes nothing from the heap.
        let mut room = [Instruction::statement(0, 0); NARROWING_MOST];
        let program = crate::pass::narrowing(
            &self.process.setup.list,
            THIS,
            &self.process.setup.host,
            narrowed,
            &mut room,
        );
        if let Err(refused) = crate::pass::install_now(program, all_threads) {
            return (-i64::from(refused.number())) as u64;
        }
        if all_threads {
            let (words, all) = narrowed.words();
            for (word, more) in self.process.narrowed.iter().zip(words) {
                word.fetch_or(more, Ordering::AcqRel);
            }
            if all {
                self.process.narrowed_all.store(true, Ordering::Release);
            }
        } else {
            self.state.narrowed.add_all(narrowed);
        }
        0
    }

    fn extended(&mut self, at: u64, len: u64) -> (u64, u64) {
        self.give_extended(at, len)
    }

    fn set_extended(&mut self, at: u64, len: u64) -> bool {
        self.take_extended(at, len)
    }

    fn word(&mut self, address: u64, op: u32, operand: u32, expected: u32) -> Option<u32> {
        self.process
            .setup
            .memory
            .word(address, op, operand, expected)
    }

    fn renew(&mut self, changes_at: u64, changes_pages: u64) -> bool {
        self.process.setup.memory.renew(changes_at, changes_pages)
    }

    fn socket(&mut self, socket: Socket) -> std::result::Result<usize, i32> {
        let made = host_socket(socket)?;
        self.state.made = Some(made);
        Ok(made as usize)
    }
}

/// Makes a socket of the host's, a descriptor among the process's own ([`guests_from`]) and the
/// caller's to close. The host's error number when there is none.
pub fn host_socket(socket: Socket) -> std::result::Result<i32, i32> {
    let family = if socket.ipv6 {
        libc::AF_INET6
    } else {
        libc::AF_INET
    };
    let (kind, protocol) = match (socket.echoes, socket.datagrams, socket.ipv6) {
        (true, _, false) => (libc::SOCK_DGRAM, libc::IPPROTO_ICMP),
        (true, _, true) => (libc::SOCK_DGRAM, libc::IPPROTO_ICMPV6),
        (false, true, _) => (libc::SOCK_DGRAM, 0),
        (false, false, _) => (libc::SOCK_STREAM, 0),
    };
    // SAFETY: plain values.
    let made = unsafe {
        raw(
            libc::SYS_socket as u64,
            [
                family as u64,
                (kind | libc::SOCK_CLOEXEC) as u64,
                protocol as u64,
                0,
                0,
                0,
            ],
        )
    } as i64;
    if made < 0 {
        return Err(-made as i32);
    }
    Ok(made as i32)
}

/// Takes one descriptor from `socket`, sent with SCM_RIGHTS, among this process's own
/// ([`guests_from`]). The host's error number when none came.
///
/// # Safety
///
/// `socket` is a socket of this process's.
unsafe fn receive_descriptor(socket: i32) -> std::result::Result<i32, i32> {
    let mut byte = 0u8;
    let mut io = libc::iovec {
        iov_base: std::ptr::from_mut(&mut byte).cast(),
        iov_len: 1,
    };
    // Room for one descriptor's control message, aligned as the host's kernel writes it.
    let mut control = [0u64; 4];
    // SAFETY: a zeroed msghdr is valid; the fields set below point at this frame's own buffers.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut io;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = std::mem::size_of_val(&control);
    // SAFETY: the message's buffers live for the call.
    let got = unsafe {
        raw(
            libc::SYS_recvmsg as u64,
            [
                socket as u64,
                std::ptr::from_mut(&mut message) as u64,
                libc::MSG_CMSG_CLOEXEC as u64,
                0,
                0,
                0,
            ],
        )
    } as i64;
    if got < 0 {
        return Err(-got as i32);
    }
    // SAFETY: the host's kernel filled the control buffer and its length.
    let header = unsafe { libc::CMSG_FIRSTHDR(&message) };
    // SAFETY: `header` points into `control` when it is not null.
    if header.is_null()
        || unsafe {
            (*header).cmsg_level != libc::SOL_SOCKET || (*header).cmsg_type != libc::SCM_RIGHTS
        }
    {
        return Err(libc::EBADMSG);
    }
    // SAFETY: an SCM_RIGHTS message carries at least one descriptor.
    Ok(unsafe { libc::CMSG_DATA(header).cast::<i32>().read_unaligned() })
}

extern "C" fn on_sigsys(_signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    let Some(process) = Process::get() else {
        return;
    };
    // SAFETY: the handler's own frame.
    let Some(state) = (unsafe { state_of(context) }) else {
        return;
    };
    state.guest_pointer = process.cpu.thread_pointer();
    // SAFETY: from here to the end the host's own code runs, with the host's thread pointer.
    unsafe { process.cpu.set_thread_pointer(state.host_pointer) };
    let mut trapped = Trapped {
        process,
        state,
        // SAFETY: the handler's own frame, which nothing else reaches while it runs.
        context: unsafe { &mut *context.cast::<libc::ucontext_t>() },
    };
    // SAFETY: the handler's own siginfo.
    let request = match unsafe { trapped.call(info) } {
        Some(call) => trapped.judge(call),
        None => Some(cpu::OTHER_KIND),
    };
    match request {
        Some(request) => run(process, trapped, request),
        None => back_to_guest(process, trapped.state),
    }
}

extern "C" fn on_kick(_signal: i32, _info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // Before anything of the thread's is looked at: its handler below this one is using it.
    // SAFETY: the handler's own frame.
    if open_call::kicked(unsafe { &mut *context.cast::<libc::ucontext_t>() }) {
        return;
    }
    let Some(process) = Process::get() else {
        return;
    };
    // SAFETY: the handler's own frame.
    let Some(state) = (unsafe { state_of(context) }) else {
        return;
    };
    let entering = std::mem::replace(&mut state.entering, false);
    if !entering {
        state.guest_pointer = process.cpu.thread_pointer();
    }
    // SAFETY: from here to the end the host's own code runs, with the host's thread pointer.
    unsafe { process.cpu.set_thread_pointer(state.host_pointer) };
    let mut trapped = Trapped {
        process,
        state,
        // SAFETY: the handler's own frame, which nothing else reaches while it runs.
        context: unsafe { &mut *context.cast::<libc::ucontext_t>() },
    };
    let request = if entering {
        trapped.keep_home();
        // Where the thread runs is its host thread: the kernel's process stops it by that number
        // ([`Process::kick`]).
        // SAFETY: plain values.
        let place = unsafe { raw(libc::SYS_gettid as u64, [0; 6]) } as u32;
        Request::Start { place }
    } else if let Some(stepped) = trapped.come_back() {
        stepped
    } else if process.setup.host.contains(&cpu::at(trapped.context)) {
        // The host's own code, which takes no kick.
        back_to_guest(process, trapped.state);
        return;
    } else {
        // Also where the code is about to make a passed call: it does so once the guest's kernel
        // lets it run on.
        Request::Stopped
    };
    run(process, trapped, request);
}

/// The signals the host's kernel raises for an exception of the processor: on a guest thread
/// whose code made it, the guest's kernel hears of the exception as its own processor would tell
/// it, and decides. One of the host's own code, also of these handlers, ends the process, which
/// first says where it was ([`host_fault`]).
const FAULTS: [i32; 5] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGTRAP,
];

extern "C" fn on_fault(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: the handler's own frame.
    let state = Process::get().and_then(|_| unsafe { state_of(context) });
    let Some(process) = Process::get() else {
        // The handlers are set only once the trap is made.
        return;
    };
    // SAFETY: the handler's own frame.
    let at = cpu::at(unsafe { &*context.cast::<libc::ucontext_t>() });
    let state = match state {
        Some(state) if !process.setup.host.contains(&at) || cpu::in_slot(state, at) => state,
        // SAFETY: the handler's own siginfo.
        _ => return host_fault(process, signal, unsafe { &*info }, at),
    };
    let mut trapped = Trapped {
        process,
        state,
        // SAFETY: the handler's own frame, which nothing else reaches while it runs.
        context: unsafe { &mut *context.cast::<libc::ucontext_t>() },
    };
    let stepped = trapped.come_back();
    trapped.state.guest_pointer = process.cpu.thread_pointer();
    // SAFETY: from here to the end the host's own code runs, with the host's thread pointer.
    unsafe { process.cpu.set_thread_pointer(trapped.state.host_pointer) };
    let request = match stepped {
        Some(stepped) => stepped,
        // SAFETY: the handler's own siginfo.
        None => unsafe { trapped.fault(signal, info) },
    };
    run(process, trapped, request);
}

/// A fault of the host's own code, or of a thread that runs no guest code: the process says what
/// it was and ends. It leaves no core dump, which would go over all the addresses the process
/// keeps and take the host long. The thread pointer may be the guest's here, so nothing uses the
/// thread's own data.
fn host_fault(process: &Process, signal: i32, info: &libc::siginfo_t, at: u64) {
    let mut line = [0u8; 256];
    let room = line.len();
    let mut rest = &mut line[..];
    // SAFETY: the signals of a fault have an address, 0 when the host's kernel sent one itself
    // (code 128).
    let address = unsafe { info.si_addr() } as u64;
    let _ = writeln!(
        rest,
        "the guest process cannot go on: signal {signal} (code {}) at {at:#x}, {:#x} from the \
         start of the host's pages, for address {address:#x}",
        info.si_code,
        at.wrapping_sub(process.setup.host.start),
    );
    let len = room - rest.len();
    // SAFETY: the bytes live for the call; then the process ends here.
    unsafe {
        let (report, text) = (process.setup.report as u64, line.as_ptr() as u64);
        raw(libc::SYS_write as u64, [report, text, len as u64, 0, 0, 0]);
        ring_lost(process);
        raw(
            libc::SYS_exit_group as u64,
            [LOST_STATUS as u64, 0, 0, 0, 0, 0],
        );
    }
}

/// The host signal that takes a guest thread to its kernel while its code runs, as the kernel's
/// process sends it ([`Process::kick`]): the same in every program of the host that uses this C
/// library.
pub fn kick_signal() -> i32 {
    libc::SIGRTMIN() + KICK_FROM_RTMIN
}

/// Hands `request` to the guest's kernel and leaves the handler as its answers say.
fn run(process: &'static Process, mut trapped: Trapped<'_>, mut request: Request) {
    // SAFETY: the channel lives in the state for as long as the thread does; the reference is
    // only used while `trapped` is.
    let channel: &Channel = unsafe { &*std::ptr::from_ref(&trapped.state.channel) };
    let after = loop {
        let after = carry_out(channel, &mut trapped, request);
        if after != After::Run {
            break after;
        }
        match trapped.go_on() {
            Some(next) => request = next,
            None => break after,
        }
    };
    match after {
        After::Run => back_to_guest(process, trapped.state),
        After::End => {
            trapped.state.after = After::End;
            // Back where [`enter`] took the thread in, with the host's thread pointer, and the
            // registers and the extended state its code had there.
            trapped.go_home();
        }
        After::Exit(status) => {
            // SAFETY: plain values; the process ends here.
            unsafe { raw(libc::SYS_exit_group as u64, [status as u64, 0, 0, 0, 0, 0]) };
        }
        After::Lost(why) => {
            // In pieces, with nothing taken from the heap.
            for piece in ["the guest process cannot go on: ", why, "\n"] {
                // SAFETY: the bytes live for the call.
                unsafe {
                    raw(
                        libc::SYS_write as u64,
                        [
                            process.setup.report as u64,
                            piece.as_ptr() as u64,
                            piece.len() as u64,
                            0,
                            0,
                            0,
                        ],
                    )
                };
            }
            // SAFETY: plain values; the process ends here.
            unsafe {
                ring_lost(process);
                raw(
                    libc::SYS_exit_group as u64,
                    [LOST_STATUS as u64, 0, 0, 0, 0, 0],
                );
            }
        }
    }
}

/// Rings the bell with this thread's number in the upper half, and waits for the kernel's process
/// to end this one. Returns at once without a bell.
///
/// # Safety
///
/// The process cannot go on: no lock is let go of any more.
unsafe fn ring_lost(process: &Process) {
    if process.setup.bell < 0 {
        return;
    }
    // SAFETY: plain values, and eight bytes of this frame's that live for the call.
    unsafe {
        let ring = raw(libc::SYS_gettid as u64, [0; 6]) << 32;
        let at = std::ptr::from_ref(&ring) as u64;
        let rung = raw(
            libc::SYS_write as u64,
            [process.setup.bell as u64, at, 8, 0, 0, 0],
        );
        if rung as i64 != 8 {
            return;
        }
        loop {
            // No descriptors and no end: only a signal wakes it.
            raw(libc::SYS_ppoll as u64, [0; 6]);
        }
    }
}

/// The status of a guest process whose host process cannot go on, as on every host.
const LOST_STATUS: i32 = 125;

/// Puts the guest's thread pointer back, last before the handler returns to the guest's code.
fn back_to_guest(process: &Process, state: &mut State) {
    // SAFETY: nothing of the host's code that uses the thread's own data runs after this: the
    // handler returns, and the host's kernel restores the frame.
    unsafe { process.cpu.set_thread_pointer(state.guest_pointer) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_the_guests_descriptors_begin_where_the_host_still_gives_as_many() {
        // A host that allows plenty: every number the table has may pass.
        assert_eq!(from(1 << 20), crate::pass::DESCRIPTORS);
        assert_eq!(from(2 * crate::pass::DESCRIPTORS), crate::pass::DESCRIPTORS);
        // A host that allows 65536, as many do: the lower half is the process's own.
        assert_eq!(from(65536), 32768);
        assert_eq!(from(1024), 512);
    }

    #[test]
    fn nfr5_the_files_a_process_maps_leave_it_numbers_of_its_own() {
        for limit in [1 << 20, 65536, 1024] {
            let own = from(limit);
            let files = u64::from(files_most(own));
            assert!(files >= own / 2 && own - files >= 128, "{limit}: {files}");
        }
    }
}
