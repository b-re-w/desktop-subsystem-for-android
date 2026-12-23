//! A guest thread's calls on Linux, caught as SIGSYS on the thread itself.
//!
//! Every thread of a guest process has the filter of [`crate::pass::filter`]. A call it does not
//! let run raises SIGSYS, whose handler runs on the thread's own signal stack. The handler and
//! the stack are in the host's own pages, which the guest's kernel set aside in the process's
//! memory map (`[host]`) and gives the guest nothing in. The handler reads the call from the signal's frame and decides it with
//! the list and the process's table of passed descriptors ([`crate::pass::List::decide`]): the
//! host's kernel carries it out right there, or the guest's kernel gets it over the thread's
//! channel ([`super::carry_out`]), and the frame takes what the kernel answers. Returning from the
//! handler runs the guest's code on with that frame.
//!
//! The same handler takes the thread in when the guest's kernel wants it while its code runs
//! (a signal for the guest, a stop): the kernel's process sends the thread the host signal
//! [`Process::kick`]. A passed call the signal broke off is handed to the guest's kernel as the
//! call it is, so the kernel delivers its own signals and restarts the call as Linux would.
//!
//! The guest's code keeps its own thread pointer in FS. The handler is host code that uses the
//! host's, so it puts the host's in FS before anything else and the guest's back last.
//!
//! A thread is entered with [`enter`]: it raises the kick on itself, and the handler asks the
//! kernel for the thread's first registers. When the kernel ends the thread, the handler puts back
//! the registers [`enter`] had and returns there.

#[cfg(target_arch = "x86_64")]
#[path = "open_call.linuxX64.rs"]
mod open_call;
#[cfg(target_arch = "aarch64")]
#[path = "open_call.linuxArm64.rs"]
mod open_call;

use super::{carry_out, After, Thread};
use crate::channel::{Call, Channel, Frame, Request, Socket, OWN_DESCRIPTOR};
use crate::pass::{
    Decision, Descriptors, Instruction, List, Narrowed, Processor, NARROWED_WORDS, NARROWING_MOST,
};
use std::arch::asm;
use std::io::{Error, Result, Write};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;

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
    /// The two bytes of the guest's code at `address`, where a system call's instruction would
    /// be. `None` when they are not both in pages the process may read now: a thread may be
    /// about to run code whose page it does not have yet.
    fn code(&self, address: u64) -> Option<[u8; 2]>;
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
    /// The processor writes and reads FS's base itself: no call to the host's kernel is needed.
    fsgsbase: bool,
    /// The calls narrowed on every thread of the process ([`Narrowed`]).
    narrowed: [AtomicU64; NARROWED_WORDS],
    narrowed_all: AtomicBool,
    /// The first descriptor number of the host process's own: no descriptor passes at it or
    /// above ([`own_descriptors`]).
    own_from: u64,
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
    let program = crate::pass::filter(&setup.list, Processor::X86_64, &setup.host)?;
    // SAFETY: plain values; the call only reads the host's auxiliary vector.
    let fsgsbase = unsafe { libc::getauxval(libc::AT_HWCAP2) } & HWCAP2_FSGSBASE != 0;
    let process = Process {
        setup,
        kick: kick_signal(),
        fsgsbase,
        narrowed: Default::default(),
        narrowed_all: AtomicBool::new(false),
        own_from: own_descriptors()?,
    };
    let process = match PROCESS.set(process) {
        Ok(()) => PROCESS.get().expect("set just now"),
        Err(_) => return Err(Error::other("the process's trap is made once")),
    };
    handle(libc::SIGSYS, on_sigsys, false)?;
    handle(process.kick, on_kick, true)?;
    for signal in FAULTS {
        handle(signal, on_fault, false)?;
    }
    crate::pass::install(&program, true)?;
    Ok(process)
}

/// Lets the process have as many descriptors as the host allows it, and says where its own begin:
/// at [`crate::pass::DESCRIPTORS`], or in the upper half of what the host allows when that is
/// fewer than twice as many. The host's kernel gives no descriptor at or above the process's
/// limit (`F_DUPFD` fails with EINVAL there), and a host commonly allows a process no more
/// than 65536, so the limit decides where the host's own may go.
pub fn own_descriptors() -> Result<u64> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a whole rlimit of this frame's.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(Error::last_os_error());
    }
    if limit.rlim_cur < limit.rlim_max {
        // A process may raise its own limit up to the hard one without any privilege.
        let raised = libc::rlimit {
            rlim_cur: limit.rlim_max,
            rlim_max: limit.rlim_max,
        };
        // SAFETY: as above.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) } == 0 {
            limit = raised;
        }
    }
    Ok(own_from(limit.rlim_cur))
}

/// Where the host process's own descriptors begin when it may have `limit` of them.
fn own_from(limit: u64) -> u64 {
    crate::pass::DESCRIPTORS.min(limit / 2)
}

/// The bit of AT_HWCAP2 that says the processor's FS and GS bases may be read and written by
/// user code (`HWCAP2_FSGSBASE`).
const HWCAP2_FSGSBASE: u64 = 1 << 1;

/// The kick is this many real-time signals past the first one the C library leaves to programs.
const KICK_FROM_RTMIN: i32 = 4;

fn handle(
    signal: i32,
    handler: extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void),
    restart: bool,
) -> Result<()> {
    // SAFETY: a zeroed sigaction is a valid one; the fields set below are plain values.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler as usize;
    // On the thread's own signal stack, with every signal held off while it runs but those of a
    // fault: one in the handler would end the process without a word. A call the kick broke off is restarted by the host where Linux restarts calls: the handler then hands
    // it to the guest's kernel as it stands.
    action.sa_flags =
        libc::SA_SIGINFO | libc::SA_ONSTACK | if restart { libc::SA_RESTART } else { 0 };
    // SAFETY: `action.sa_mask` is this function's own.
    unsafe { libc::sigfillset(&mut action.sa_mask) };
    for fault in FAULTS {
        // SAFETY: as above.
        unsafe { libc::sigdelset(&mut action.sa_mask, fault) };
    }
    // SAFETY: `action` is a whole sigaction; no old one is asked for.
    if unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// How many bytes a guest thread's signal stack has: the handler, the kernel's answers and a
/// filter it may make. Pages it does not touch take no memory.
pub const SIGNAL_STACK: usize = crate::pass::HOST_THREAD_PAGES as usize * 4096;

/// The most of [`enter`]'s extended state the thread keeps to go back to: more than any XSAVE
/// area a processor has today (AMX's tiles make one about 11 KiB). A longer area has its first
/// part put back, which is the state the host's own code may rely on.
const HOME_EXTENDED: usize = 16 << 10;

/// What a guest thread keeps, at the start of its signal stack, where the handler finds it.
struct State {
    channel: Channel,
    /// The calls narrowed on this thread alone.
    narrowed: Narrowed,
    /// FS's base for the guest's code, and for the host's.
    guest_fs: u64,
    host_fs: u64,
    /// Where the guest thread's id is cleared and woken when it ends, as the guest's kernel said
    /// (`set_tid_address`, `CLONE_CHILD_CLEARTID`): the host thread's own is its C library's.
    clear_tid: u64,
    /// The thread is about to run guest code for the first time.
    entering: bool,
    /// The registers [`enter`] had, to go back to when the thread ends, and its extended state:
    /// the first `home_len` bytes of `home_extended`. The handler takes no memory from the heap,
    /// so the room is here, in pages that take memory only once touched.
    home: [libc::greg_t; 23],
    home_extended: [u8; HOME_EXTENDED],
    home_len: usize,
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
            guest_fs: 0,
            host_fs: fs_base(process),
            clear_tid: 0,
            entering: true,
            home: [0; 23],
            home_extended: [0; HOME_EXTENDED],
            home_len: 0,
            made: None,
            after: After::Run,
        });
    }
    let alternate = libc::stack_t {
        ss_sp: stack,
        ss_flags: 0,
        ss_size: SIGNAL_STACK,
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

/// A system call made by this code, which the filter lets through: what the host's kernel returns,
/// an error's number negated. It touches nothing of the C library, which keeps its error in the
/// thread's own data.
///
/// # Safety
///
/// The call is one the caller answers for.
#[inline(always)]
unsafe fn raw(number: u64, arguments: [u64; 6]) -> u64 {
    let result: u64;
    // SAFETY: the caller's contract; `syscall` changes rcx and r11 and nothing else.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") arguments[0],
            in("rsi") arguments[1],
            in("rdx") arguments[2],
            in("r10") arguments[3],
            in("r8") arguments[4],
            in("r9") arguments[5],
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    result
}

const ARCH_SET_FS: u64 = 0x1002;
const ARCH_GET_FS: u64 = 0x1003;
const ARCH_SET_GS: u64 = 0x1001;
const ARCH_GET_GS: u64 = 0x1004;

fn fs_base(process: &Process) -> u64 {
    if process.fsgsbase {
        let base: u64;
        // SAFETY: the processor and the host allow the instruction (AT_HWCAP2).
        unsafe { asm!("rdfsbase {}", out(reg) base, options(nostack, preserves_flags)) };
        return base;
    }
    let mut base = 0u64;
    // SAFETY: the host's kernel writes the base into `base`.
    unsafe {
        raw(
            libc::SYS_arch_prctl as u64,
            [
                ARCH_GET_FS,
                std::ptr::from_mut(&mut base) as u64,
                0,
                0,
                0,
                0,
            ],
        )
    };
    base
}

/// # Safety
///
/// Nothing of the host's code that runs after this, up to the next change of FS, uses the
/// thread's own data unless `base` is the host's.
unsafe fn set_fs_base(process: &Process, base: u64) {
    if process.fsgsbase {
        // SAFETY: as in `fs_base`; the caller's contract for what follows.
        unsafe { asm!("wrfsbase {}", in(reg) base, options(nostack, preserves_flags)) };
        return;
    }
    // SAFETY: plain values; the caller's contract for what follows.
    unsafe { raw(libc::SYS_arch_prctl as u64, [ARCH_SET_FS, base, 0, 0, 0, 0]) };
}

fn gs_base() -> u64 {
    let mut base = 0u64;
    // SAFETY: the host's kernel writes the base into `base`.
    unsafe {
        raw(
            libc::SYS_arch_prctl as u64,
            [
                ARCH_GET_GS,
                std::ptr::from_mut(&mut base) as u64,
                0,
                0,
                0,
                0,
            ],
        )
    };
    base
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

/// What the handler reaches of one waiting guest thread: its frame and its state.
struct Trapped<'a> {
    process: &'static Process,
    state: &'a mut State,
    context: &'a mut libc::ucontext_t,
}

const R: [libc::c_int; 18] = [
    libc::REG_RAX,
    libc::REG_RCX,
    libc::REG_RDX,
    libc::REG_RBX,
    libc::REG_RSP,
    libc::REG_RBP,
    libc::REG_RSI,
    libc::REG_RDI,
    libc::REG_R8,
    libc::REG_R9,
    libc::REG_R10,
    libc::REG_R11,
    libc::REG_R12,
    libc::REG_R13,
    libc::REG_R14,
    libc::REG_R15,
    libc::REG_RIP,
    libc::REG_EFL,
];

impl Trapped<'_> {
    fn reg(&self, which: libc::c_int) -> u64 {
        self.context.uc_mcontext.gregs[which as usize] as u64
    }

    fn set_reg(&mut self, which: libc::c_int, value: u64) {
        self.context.uc_mcontext.gregs[which as usize] = value as libc::greg_t;
    }

    fn arguments(&self) -> [u64; 6] {
        [
            libc::REG_RDI,
            libc::REG_RSI,
            libc::REG_RDX,
            libc::REG_R10,
            libc::REG_R8,
            libc::REG_R9,
        ]
        .map(|which| self.reg(which))
    }

    /// The thread's extended state in its signal frame, as the host's kernel laid it out there:
    /// an XSAVE area in the standard form, and the parts it holds.
    fn extended_area(&mut self) -> Option<(&mut [u8], u64)> {
        let area = self.context.uc_mcontext.fpregs.cast::<u8>();
        if area.is_null() {
            return None;
        }
        // The words the host's kernel leaves in the area's bytes for software: a magic word, the
        // whole length, the parts, and the XSAVE area's own length.
        // SAFETY: the frame's area is at least the 512 bytes of FXSAVE, which hold these words.
        let (magic, features, len) = unsafe {
            (
                area.add(SW_BYTES).cast::<u32>().read_unaligned(),
                area.add(SW_BYTES + 8).cast::<u64>().read_unaligned(),
                area.add(SW_BYTES + 16).cast::<u32>().read_unaligned(),
            )
        };
        let (len, features) = if magic == FP_XSTATE_MAGIC1 {
            (len as usize, features)
        } else {
            // FXSAVE alone: the x87 and SSE state.
            (FXSAVE_LEN, 0b11)
        };
        // SAFETY: the host's kernel wrote `len` bytes there for this frame.
        Some((
            unsafe { std::slice::from_raw_parts_mut(area, len) },
            features,
        ))
    }
}

/// Where in FXSAVE's area the host's kernel writes what software reads of the frame
/// (`struct _fpx_sw_bytes`), and the magic word that says the XSAVE area follows.
const SW_BYTES: usize = 464;
const SW_BYTES_END: usize = 512;
const FXSAVE_LEN: usize = 512;
const FP_XSTATE_MAGIC1: u32 = 0x4650_5853;

/// The offset of FS's and GS's bases in a frame ([`crate::x86_64::FRAME`]).
const FRAME_FS: usize = crate::x86_64::FRAME_FS_BASE;
const FRAME_GS: usize = crate::x86_64::FRAME_GS_BASE;

impl Thread for Trapped<'_> {
    fn before(&mut self) -> bool {
        if let Some(made) = self.state.made.take() {
            // SAFETY: the socket was made for the kernel, which took its own descriptor of it.
            unsafe { raw(libc::SYS_close as u64, [made as u64, 0, 0, 0, 0, 0]) };
        }
        self.process.setup.memory.apply()
    }

    fn set_result(&mut self, result: u64) {
        self.set_reg(libc::REG_RAX, result);
    }

    fn frame(&self) -> Frame {
        let mut frame: Frame = [0; crate::channel::FRAME];
        for (index, which) in R.iter().enumerate() {
            frame[index] = self.reg(*which);
        }
        frame[FRAME_FS] = self.state.guest_fs;
        frame[FRAME_GS] = gs_base();
        frame
    }

    fn set_frame(&mut self, frame: &Frame) {
        for (index, which) in R.iter().enumerate() {
            self.set_reg(*which, frame[index]);
        }
        self.state.guest_fs = frame[FRAME_FS];
        if frame[FRAME_GS] != gs_base() {
            // SAFETY: plain values; GS is not the host code's.
            unsafe {
                raw(
                    libc::SYS_arch_prctl as u64,
                    [ARCH_SET_GS, frame[FRAME_GS], 0, 0, 0, 0],
                )
            };
        }
    }

    fn host(&mut self, call: &Call) -> u64 {
        if call.number == libc::SYS_set_tid_address as u64 {
            // The host thread's own word is its C library's: the guest's is cleared and woken
            // here when the guest thread ends.
            self.state.clear_tid = call.arguments[0];
            return 0;
        }
        // SAFETY: the guest's kernel checked the call and asks the host's to carry it out.
        unsafe { raw(call.number, call.arguments) }
    }

    fn wait(&mut self, call: &Call, place: u64, until: [u64; 2]) -> u64 {
        // A `timespec` of the host's: two words of 64 bits, which the call reads as it begins.
        let mut words = [0; 7];
        words[0] = call.number;
        words[1..].copy_from_slice(&call.arguments);
        if let Some(argument) = usize::try_from(place)
            .ok()
            .and_then(|at| words[1..].get_mut(at))
        {
            *argument = until.as_ptr() as u64;
        }
        // Every signal is held off again after the call, as in the whole handler.
        let masks = [!(1 << (self.process.kick - 1)), !0];
        // SAFETY: the words and the time live until the call returned, and the handler's own
        // stack has room for the kick's, which finds the thread there and touches nothing else.
        unsafe { open_call::dsx_open_call(words.as_ptr(), masks.as_ptr()) }
    }

    fn take_descriptor(&mut self, number: u64) -> u64 {
        let own_from = self.process.own_from;
        // SAFETY: the socket is the process's own to the kernel's process.
        let received = unsafe { receive_descriptor(self.process.setup.socket, own_from) };
        if number == OWN_DESCRIPTOR {
            // Kept among the process's own, for a call the kernel has it make next.
            return match received {
                Ok(got) => got as u64,
                Err(error) => (-i64::from(error)) as u64,
            };
        }
        if number >= own_from {
            // The host process's own are there: the descriptor stays the guest kernel's alone.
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
                        [got as u64, number, libc::O_CLOEXEC as u64, 0, 0, 0],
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
            Processor::X86_64,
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
        let memory = self.process.setup.memory;
        match self.extended_area() {
            Some((area, features)) if area.len() as u64 <= len => {
                if memory.write_kernel(at, area) {
                    (area.len() as u64, features)
                } else {
                    (0, features)
                }
            }
            Some((_, features)) => (0, features),
            None => (0, 0),
        }
    }

    fn set_extended(&mut self, at: u64, len: u64) -> bool {
        let memory = self.process.setup.memory;
        let Some((area, _)) = self.extended_area() else {
            return false;
        };
        let Ok(len) = usize::try_from(len) else {
            return false;
        };
        if len > area.len() || !(FXSAVE_LEN..=HOME_EXTENDED).contains(&len) {
            return false;
        }
        // Read whole before any of it is taken, on the handler's own stack: the handler takes
        // nothing from the heap.
        let mut given = [0u8; HOME_EXTENDED];
        if !memory.read_kernel(at, &mut given[..len]) {
            return false;
        }
        // The words for software stay the host's: they tell it how to read the area back.
        area[..SW_BYTES].copy_from_slice(&given[..SW_BYTES]);
        area[SW_BYTES_END..len].copy_from_slice(&given[SW_BYTES_END..len]);
        true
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
        // The descriptor sits among the host process's own, where none passes, until the
        // kernel's process took its own, and is closed then.
        // SAFETY: plain values; `made` is this process's own.
        let moved = unsafe {
            raw(
                libc::SYS_fcntl as u64,
                [
                    made as u64,
                    libc::F_DUPFD_CLOEXEC as u64,
                    self.process.own_from,
                    0,
                    0,
                    0,
                ],
            )
        } as i64;
        // SAFETY: as above.
        unsafe { raw(libc::SYS_close as u64, [made as u64, 0, 0, 0, 0, 0]) };
        if moved < 0 {
            return Err(-moved as i32);
        }
        self.state.made = Some(moved as i32);
        Ok(moved as usize)
    }
}

/// Takes one descriptor from `socket`, sent with SCM_RIGHTS, as a new descriptor of this process
/// at `own_from` or above, where no descriptor passes. The host's error number when none came.
///
/// # Safety
///
/// `socket` is a socket of this process's.
unsafe fn receive_descriptor(socket: i32, own_from: u64) -> std::result::Result<i32, i32> {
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
    let got = unsafe { libc::CMSG_DATA(header).cast::<i32>().read_unaligned() };
    // Among the host process's own, until it goes where the kernel says.
    // SAFETY: plain values; `got` is this process's own.
    let moved = unsafe {
        raw(
            libc::SYS_fcntl as u64,
            [got as u64, libc::F_DUPFD_CLOEXEC as u64, own_from, 0, 0, 0],
        )
    } as i64;
    // SAFETY: as above.
    unsafe { raw(libc::SYS_close as u64, [got as u64, 0, 0, 0, 0, 0]) };
    if moved < 0 {
        return Err(-moved as i32);
    }
    Ok(moved as i32)
}

/// What a SIGSYS of seccomp says of the call it stopped (`siginfo_t`'s `_sigsys`): the call's
/// number and the processor kind it was made as.
///
/// # Safety
///
/// `info` is the handler's own.
unsafe fn sigsys(info: *const libc::siginfo_t) -> (u64, u32) {
    // After the three words every siginfo starts with and the padding of the union: the address
    // of the call, then its number, then its processor kind.
    // SAFETY: the caller's contract; the host's kernel wrote the union for SIGSYS.
    unsafe {
        let base = info.cast::<u8>();
        (
            base.add(24).cast::<i32>().read() as u64,
            base.add(28).cast::<u32>().read(),
        )
    }
}

/// x86-64's general protection fault, which a call of another processor's kind raises where the
/// guest's kernel has no such calls.
const GENERAL_PROTECTION: u8 = 13;

extern "C" fn on_sigsys(_signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    let Some(process) = Process::get() else {
        return;
    };
    // SAFETY: the handler's own frame.
    let Some(state) = (unsafe { state_of(context) }) else {
        return;
    };
    state.guest_fs = fs_base(process);
    // SAFETY: from here to the end the host's own code runs, with the host's thread pointer.
    unsafe { set_fs_base(process, state.host_fs) };
    // SAFETY: the handler's own frame and siginfo.
    let (number, arch) = unsafe { sigsys(info) };
    let mut trapped = Trapped {
        process,
        state,
        // SAFETY: the handler's own frame, which nothing else reaches while it runs.
        context: unsafe { &mut *context.cast::<libc::ucontext_t>() },
    };
    let arguments = trapped.arguments();
    let request = if arch != crate::pass::arch_word(Processor::X86_64) {
        Request::Fault {
            vector: GENERAL_PROTECTION,
        }
    } else {
        let narrowed = process.narrowed(&trapped.state.narrowed);
        let decision = process.setup.list.decide(
            Processor::X86_64,
            number,
            &arguments,
            &process.descriptors(),
            &narrowed,
        );
        let call = Call {
            number,
            arguments,
            next: trapped.reg(libc::REG_RIP),
        };
        if decision == Decision::Host {
            // SAFETY: the guest's kernel passed what the call uses, and the host's carries it out.
            let result = unsafe { raw(number, arguments) };
            trapped.set_result(result);
            back_to_guest(process, trapped.state);
            return;
        }
        Request::Syscall(call)
    };
    run(process, trapped, request);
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
        state.guest_fs = fs_base(process);
    }
    // SAFETY: from here to the end the host's own code runs, with the host's thread pointer.
    unsafe { set_fs_base(process, state.host_fs) };
    let mut trapped = Trapped {
        process,
        state,
        // SAFETY: the handler's own frame, which nothing else reaches while it runs.
        context: unsafe { &mut *context.cast::<libc::ucontext_t>() },
    };
    let request = if entering {
        trapped.state.home = trapped.context.uc_mcontext.gregs;
        let mut home = [0u8; HOME_EXTENDED];
        let mut home_len = 0;
        if let Some((area, _)) = trapped.extended_area() {
            home_len = area.len().min(HOME_EXTENDED);
            home[..home_len].copy_from_slice(&area[..home_len]);
        }
        trapped.state.home_extended = home;
        trapped.state.home_len = home_len;
        // Where the thread runs is its host thread: the kernel's process stops it by that number
        // ([`Process::kick`]).
        // SAFETY: plain values.
        let place = unsafe { raw(libc::SYS_gettid as u64, [0; 6]) } as u32;
        Request::Start { place }
    } else if process.setup.host.contains(&trapped.reg(libc::REG_RIP)) {
        // The host's own code, which takes no kick.
        back_to_guest(process, trapped.state);
        return;
    } else {
        let at = trapped.reg(libc::REG_RIP);
        // The signal may have come before the thread's first instruction at `at`, whose page is
        // then not there: a touch of it here would end the process, with every signal held off.
        let instruction = process.setup.memory.code(at);
        let number = trapped.reg(libc::REG_RAX);
        let arguments = trapped.arguments();
        let passes = instruction == Some(crate::x86_64::SYSCALL_INSTRUCTION)
            && process.setup.list.decide(
                Processor::X86_64,
                number,
                &arguments,
                &process.descriptors(),
                &process.narrowed(&trapped.state.narrowed),
            ) == Decision::Host;
        if passes {
            // A passed call the host's kernel broke off and set up to be made again, or one
            // about to be made. The guest's kernel delivers what made it take the thread, and
            // then has the call made again or fails it as Linux does; made again, it is the
            // host's kernel that makes it once more.
            let result = process.setup.list.broke_off(Processor::X86_64, number);
            let call = Call {
                number,
                arguments,
                next: at + 2,
            };
            trapped.set_reg(libc::REG_RIP, at + 2);
            trapped.set_reg(libc::REG_RAX, result);
            Request::Broke { call, result }
        } else {
            Request::Stopped
        }
    };
    run(process, trapped, request);
}

/// The processor's exception numbers that a fault's frame names (`REG_TRAPNO`), which the
/// guest's kernel takes as its own processor's.
const PAGE_FAULT: u64 = 14;
const DEBUG: u64 = 1;
/// The bit of a page fault's error code for a write, and the one for fetching an instruction.
const FAULT_WRITE: u64 = 1 << 1;
const FAULT_FETCH: u64 = 1 << 4;
/// DR6's bit for one instruction run (`BS`): a host program gets no other debug exception, since
/// it cannot set the processor's debug registers.
const DR6_SINGLE_STEP: u64 = 1 << 14;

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
    // SAFETY: as above.
    let frame = unsafe { &mut *context.cast::<libc::ucontext_t>() };
    let at = frame.uc_mcontext.gregs[libc::REG_RIP as usize] as u64;
    let Some(process) = Process::get() else {
        // The handlers are set only once the trap is made.
        return;
    };
    let state = match state {
        Some(state) if !process.setup.host.contains(&at) => state,
        // SAFETY: the handler's own siginfo.
        _ => return host_fault(process, signal, unsafe { &*info }, at),
    };
    state.guest_fs = fs_base(process);
    // SAFETY: from here to the end the host's own code runs, with the host's thread pointer.
    unsafe { set_fs_base(process, state.host_fs) };
    let trapped = Trapped {
        process,
        state,
        context: frame,
    };
    let gregs = &trapped.context.uc_mcontext.gregs;
    let vector = gregs[libc::REG_TRAPNO as usize] as u64;
    let error = gregs[libc::REG_ERR as usize] as u64;
    let request = match vector {
        PAGE_FAULT => Request::Memory {
            address: gregs[libc::REG_CR2 as usize] as u64,
            write: error & FAULT_WRITE != 0,
            execute: error & FAULT_FETCH != 0,
        },
        DEBUG => Request::Debug {
            status: DR6_SINGLE_STEP,
        },
        vector => Request::Fault {
            vector: u8::try_from(vector).unwrap_or(u8::MAX),
        },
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
fn run(process: &'static Process, mut trapped: Trapped<'_>, request: Request) {
    // SAFETY: the channel lives in the state for as long as the thread does; the reference is
    // only used while `trapped` is.
    let channel: &Channel = unsafe { &*std::ptr::from_ref(&trapped.state.channel) };
    let after = carry_out(channel, &mut trapped, request);
    match after {
        After::Run => back_to_guest(process, trapped.state),
        After::End => {
            let clear = trapped.state.clear_tid;
            if clear != 0 {
                // The guest's kernel cleared the word as the thread ended; whoever waits on it
                // waits on the host's futex queues, which hold the waiters, so the wake is made
                // there. A waiter of either kind is woken: the private one and the shared one.
                for op in [
                    libc::FUTEX_WAKE,
                    libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
                ] {
                    // SAFETY: plain values; a wake changes no memory.
                    unsafe {
                        raw(
                            libc::SYS_futex as u64,
                            [clear, op as u64, i32::MAX as u64, 0, 0, 0],
                        )
                    };
                }
            }
            trapped.state.after = After::End;
            // Back where [`enter`] took the thread in, with the host's thread pointer, and the
            // registers and the extended state its code had there.
            trapped.context.uc_mcontext.gregs = trapped.state.home;
            let home = trapped.state.home_extended;
            let home_len = trapped.state.home_len;
            if let Some((area, _)) = trapped.extended_area() {
                let len = area.len().min(home_len);
                area[..len].copy_from_slice(&home[..len]);
            }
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
    unsafe { set_fs_base(process, state.guest_fs) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_the_host_descriptors_begin_where_the_host_still_gives_descriptors() {
        // A host that allows plenty: every number the table has may pass.
        assert_eq!(own_from(1 << 20), crate::pass::DESCRIPTORS);
        assert_eq!(
            own_from(2 * crate::pass::DESCRIPTORS),
            crate::pass::DESCRIPTORS
        );
        // A host that allows 65536, as many do: the lower half passes, the host's are above.
        assert_eq!(own_from(65536), 32768);
        assert_eq!(own_from(1024), 512);
    }

    #[test]
    fn fr49_the_frame_holds_the_registers_in_the_order_of_a_frame() {
        assert_eq!(R.len() + 2, crate::x86_64::FRAME.len());
        assert_eq!(R[crate::x86_64::FRAME_RIP], libc::REG_RIP);
        assert_eq!(R[crate::x86_64::FRAME_RFLAGS], libc::REG_EFL);
    }
}
