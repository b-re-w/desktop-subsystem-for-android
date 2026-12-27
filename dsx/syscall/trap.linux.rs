//! A guest thread's calls on Linux, caught as SIGSYS on the thread itself.
//!
//! Every guest thread has the filter of [`crate::pass::filter`]. A call it does not
//! let run raises SIGSYS, whose handler runs on the thread's own signal stack. The handler and
//! the stack are in the host's own pages, which the guest's kernel set aside in the process's
//! memory map (`[host]`) and gives the guest nothing in. The handler reads the call from the
//! signal's frame and decides it with the list and the process's table of passed descriptors
//! ([`crate::pass::List::decide`]): the host's kernel carries it out right there, or the guest's
//! kernel gets it over the thread's channel ([`super::carry_out`]), and the frame takes what the
//! kernel answers. The guest's kernel also gets a call for which the host's did not find the
//! program's memory. Returning from the handler runs the guest's code on with that frame.
//!
//! The handler runs under the thread's filter as the guest's code does. So it makes no call but
//! those of the filter's list, with the mark that tells them from the guest's
//! ([`crate::pass::marked`]), and none of them through the C library. It maps nothing and holds no
//! descriptor of its own: whatever changes the process's memory or its descriptors, the kernel's
//! process has another thread do.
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
//! before anything else and the guest's back last. The host's is the one of the process's first
//! thread, for every thread: nothing the handler calls keeps anything there.
//!
//! A thread is entered with [`enter`]: it makes a call that its filter refuses, and the handler asks
//! the kernel for the thread's first registers. When the kernel ends the thread, the handler puts
//! back the registers [`enter`] had and returns there.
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
use crate::channel::{Call, Channel, Frame, Request, STANDS};
use crate::own_call::{leave, on_descriptor, own, raw};
use crate::pass::{
    marked, Decision, Descriptors, Instruction, List, Narrowed, Route, IOCTL, NARROWING_MOST,
    READ_AT, WRITE_AT,
};
use std::io::{Error, Result, Write};
use std::ops::Range;
use std::sync::OnceLock;

#[cfg(target_arch = "aarch64")]
#[path = "trap.linuxArm64.rs"]
mod cpu;
#[cfg(target_arch = "x86_64")]
#[path = "trap.linuxX64.rs"]
mod cpu;

#[cfg(target_arch = "aarch64")]
pub use cpu::sve_length;
pub use cpu::CODE_AT;
use cpu::THIS;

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
    /// Whether the kernel's process takes and gives back the right to write to the process's memory
    /// itself, with no thread of the process ([`dsx_memory::outside`]).
    pub rights_from_outside: bool,
    /// Whether it takes pages away itself too.
    pub moves_from_outside: bool,
    /// The process's bell, where somebody writes down what a process was doing that cannot go
    /// on: its kernel's process hears of it there, and ends it. -1 where nobody does.
    pub bell: i32,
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
}

/// Makes the process's trap: the handlers of SIGSYS, of the kick and of the faults, for every
/// thread the process has and will have. Called once, before the first guest thread is entered. Each
/// guest thread takes its filter ([`crate::pass::filter`]) before it is.
pub fn prepare(setup: Setup) -> Result<&'static Process> {
    let process = Process {
        setup,
        kick: kick_signal(),
        cpu: cpu::Host::new(),
        guests_from: allow_descriptors()?,
    };
    let process = match PROCESS.set(process) {
        Ok(()) => PROCESS.get().expect("set just now"),
        Err(_) => return Err(Error::other("the process's trap is made once")),
    };
    // The restart is for ARM64, whose host kernel looks at the first argument of a call that
    // raises SIGSYS as if it were a result: with it, it leaves one that reads as -ERESTARTSYS.
    handle(libc::SIGSYS, on_sigsys, cfg!(target_arch = "aarch64"))?;
    handle(process.kick, on_kick, true)?;
    for signal in FAULTS {
        handle(signal, on_fault, false)?;
    }
    Ok(process)
}

/// Has the host's kernel call `handler` for `signal`, and with `restart` make a call the signal
/// broke off again.
fn handle(
    signal: i32,
    handler: extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void),
    restart: bool,
) -> Result<()> {
    /// `struct sigaction` as the host's kernel takes it, which the C library's differs from.
    #[repr(C)]
    struct Action {
        handler: usize,
        flags: u64,
        restorer: usize,
        mask: u64,
    }
    const SA_RESTORER: u64 = 0x0400_0000;
    // On the thread's own signal stack, with every signal held off while it runs but those of a
    // fault: one in the handler would end the process without a word. A call the kick broke off is
    // restarted by the host where Linux restarts calls: the handler then hands it to the guest's
    // kernel as it stands.
    let restart = if restart { libc::SA_RESTART } else { 0 };
    let action = Action {
        handler: handler as usize,
        flags: (libc::SA_SIGINFO | libc::SA_ONSTACK | restart) as u64 | SA_RESTORER,
        // The process's own: it returns with the mark its filter looks for, and on ARM64 the host's
        // kernel would else go back through its vDSO, which a guest process has no more.
        restorer: cpu::dsx_signal_return as *const () as usize,
        mask: FAULTS
            .iter()
            .fold(u64::MAX, |mask, fault| mask & !(1 << (fault - 1))),
    };
    // SAFETY: `action` is a whole action in the kernel's layout, whose mask is 8 bytes long; no
    // old one is asked for.
    let done = unsafe {
        libc::syscall(
            libc::SYS_rt_sigaction,
            signal,
            std::ptr::from_ref(&action),
            std::ptr::null_mut::<Action>(),
            std::mem::size_of::<u64>(),
        )
    };
    if done != 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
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

/// What a guest thread keeps, at the start of its handler's stack, where the handler finds it.
struct State {
    channel: Channel,
    /// The calls narrowed on this thread.
    narrowed: Narrowed,
    /// The thread pointer of the guest's code, and of the host's.
    guest_pointer: u64,
    host_pointer: u64,
    /// The thread is about to run guest code for the first time.
    entering: bool,
    /// What the thread keeps of its processor's: the registers [`enter`] had, to go back to when the
    /// thread ends.
    kept: cpu::Kept,
    after: After,
    /// Whether the kernel's process mended the thread's last fault in memory that is changed from
    /// outside by itself, and how many orders the thread that changes the memory otherwise had been
    /// given as the thread told of the one it is in ([`State::foretell`]).
    mended: bool,
    orders: Option<u32>,
    /// Whether this thread took the pages away itself that its last munmap() was for, and whether it is in
    /// one now.
    empties: bool,
    unmaps: bool,
}

impl State {
    /// Before the kernel is told of `request`, a fault that came with `signal`: who changes the
    /// process's memory sleeps on when the kernel's process needed it for nothing the last time.
    fn foretell(&mut self, signal: i32, request: &Request) {
        if !in_looked_after(signal, request) {
            return;
        }
        if self.mended {
            self.channel.kernel_changes();
        }
        self.orders = Some(self.channel.orders());
    }

    /// The kernel is told of munmap() next. Whoever changes the process's memory sleeps on when this
    /// thread did what was to do the last time, or where nobody is needed for it (`moves`).
    fn unmaps(&mut self, moves: bool) {
        if self.empties || moves {
            self.channel.kernel_changes();
        }
        self.unmaps = true;
    }

    /// Once the kernel mended the fault, or did what the call asked for.
    fn learn(&mut self) {
        if let Some(before) = self.orders.take() {
            self.mended = self.channel.orders() == before;
        }
        // Before the thread's own code can find what the kernel took away.
        let emptied = self.channel.empty();
        if std::mem::take(&mut self.unmaps) {
            self.empties = emptied;
        }
    }
}

/// Runs a guest thread on the calling host thread, over `channel`, until the kernel ends it.
/// The process's trap is made ([`prepare`]), and the calling thread has its filter
/// ([`crate::pass::filter`]).
///
/// `stack_at` is where the guest's kernel set aside [`SIGNAL_STACK`] bytes of the thread's own
/// host pages in the process's memory map: the handler's stack is there. The thread comes back with
/// every signal held off. Its floating point and vector registers are the guest's then. A process that
/// cannot go on ends here, as one does whose thread runs already ([`lost`]).
///
/// # Safety
///
/// The [`SIGNAL_STACK`] bytes from `stack_at` are mapped for reading and writing, but for the pages
/// that are as [`CODE_AT`] says, and are this thread's own for as long as it runs.
pub unsafe fn enter(channel: Channel, stack_at: u64) -> After {
    let Some(process) = Process::get() else {
        return After::Lost("the process has no trap");
    };
    let state_at = stack_at + cpu::STATE_AT;
    let state = state_at as *mut State;
    // SAFETY: the caller's contract; the stack is page aligned and far larger than a State.
    unsafe {
        state.write(State {
            channel,
            narrowed: Narrowed::NONE,
            guest_pointer: 0,
            host_pointer: process.cpu.thread_pointer(),
            entering: true,
            kept: cpu::Kept::NEW,
            after: After::Run,
            mended: true,
            orders: None,
            empties: false,
            unmaps: false,
        });
    }
    let alternate = libc::stack_t {
        ss_sp: state_at as *mut libc::c_void,
        ss_flags: 0,
        ss_size: cpu::HANDLER_STACK,
    };
    let disable = libc::stack_t {
        ss_sp: std::ptr::null_mut(),
        ss_flags: libc::SS_DISABLE,
        ss_size: 0,
    };
    let stack = |stack: &libc::stack_t| {
        let arguments = [std::ptr::from_ref(stack) as u64, 0, 0, 0, 0, 0];
        // SAFETY: the stack is this thread's own until it is disabled below.
        unsafe { own(libc::SYS_sigaltstack, arguments) }
    };
    let hold = |signals: u64| {
        let set = std::ptr::from_ref(&signals) as u64;
        let arguments = [libc::SIG_SETMASK as u64, set, 0, 8, 0, 0];
        // SAFETY: the set lives for the call.
        unsafe { own(libc::SYS_rt_sigprocmask, arguments) };
    };
    if stack(&alternate) != 0 {
        // SAFETY: the state was written above, and nothing else reaches it.
        let channel = unsafe { &(*state).channel };
        lost(
            process,
            channel,
            "the host refused a guest thread's signal stack",
        );
    }
    // The guest's code runs with the signals let in that the thread has here.
    hold(0);
    // The refused call takes the thread in: the handler asks for its first registers and runs the
    // guest's code from there, and comes back here when the kernel ends the thread.
    cpu::refused_call();
    hold(u64::MAX);
    // The handler has returned, and nothing runs on that stack any more.
    stack(&disable);
    // SAFETY: the state was written above and the handler is done with it.
    unsafe {
        let after = (*state).after;
        if after == After::Run {
            // The guest's code would have gone on in the host's, right behind the call above.
            let why = "the guest's kernel let a thread run that it gave no registers";
            lost(process, &(*state).channel, why);
        }
        std::ptr::drop_in_place(state);
        after
    }
}

/// The whole life of a guest thread on a host thread that has nothing else to do: [`enter`], and
/// then the host thread ends. Once it says so on its channel ([`Channel::left`]) it uses neither that
/// nor its stacks any more.
///
/// # Safety
///
/// As [`enter`]. Nothing waits for the calling thread to come back, and the C library knows nothing
/// of it.
pub unsafe fn live(channel: Channel, stack_at: u64) -> ! {
    let (left, bell) = channel.leaves();
    // SAFETY: the caller's contract.
    let after = unsafe { enter(channel, stack_at) };
    if after != After::End {
        end_process(LOST_STATUS);
    }
    // SAFETY: the channel's page is mapped still, and the thread came back with every signal held off.
    unsafe { leave(left, bell) }
}

/// Ends the process with `status`, from a guest thread.
fn end_process(status: i32) -> ! {
    loop {
        // SAFETY: plain values; the process ends here.
        unsafe { own(libc::SYS_exit_group, [status as u64, 0, 0, 0, 0, 0]) };
    }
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
/// read. A read of a page that is not there or of one past the end of its file raises its signal in
/// the instructions of [`cpu::dsx_copy_own`], whose handler has it fail ([`cpu::copy_failed`]).
fn read_own(at: u64, bytes: &mut [u8]) -> bool {
    // SAFETY: `bytes` takes as many bytes as said; a read that fails is what the function is for.
    unsafe { cpu::dsx_copy_own(bytes.as_mut_ptr(), at, bytes.len()) == 0 }
}

/// A thread that waits for the kernel, as the kernel's process reaches it: what its code had in its
/// processor is in the signal's frame that its handler has. The thread does nothing for what is
/// asked here.
///
/// The process may write what is read here, as it may give its registers any values. So every place
/// that is named in it is looked at first, and nothing is read or written but among the thread's
/// own pages.
pub struct Waiting<'a> {
    /// What the thread said of its frame ([`Channel::stands`]).
    pub stands: [u64; STANDS],
    /// Where its own pages are.
    pub pages: Range<u64>,
    /// Reads the memory of the thread's process, and says whether it could.
    pub read: &'a dyn Fn(u64, &mut [u8]) -> bool,
    /// Writes it.
    pub write: &'a dyn Fn(u64, &[u8]) -> bool,
}

impl Waiting<'_> {
    /// The registers of the thread's code. `None` when no frame is there.
    pub fn registers(&self) -> Option<Frame> {
        const WORD: usize = std::mem::size_of::<u64>();
        let [context, pointer, more] = self.stands;
        let from = context.checked_add(cpu::MACHINE_AT as u64)?;
        let mut bytes = [0u8; WORD * cpu::MACHINE];
        if !self.has(from, bytes.len()) || !(self.read)(from, &mut bytes) {
            return None;
        }
        let mut words = bytes.chunks_exact(WORD);
        let machine = std::array::from_fn(|_| {
            (words.next().and_then(|word| word.try_into().ok())).map_or(0, u64::from_ne_bytes)
        });
        Some(cpu::frame(&machine, pointer, more))
    }

    /// The thread's extended state, and the parts it has (XCR0's bits), as the guest's kernel has it.
    pub fn extended(&self) -> Option<(Vec<u8>, u64)> {
        cpu::extended(self, cpu::sve_length())
    }

    /// Has the thread go on with the extended state `state`. Whether it does: not with one that no
    /// thread here can have.
    pub fn set_extended(&self, state: &[u8]) -> bool {
        cpu::set_extended(self, state, cpu::sve_length())
    }

    fn context(&self) -> u64 {
        self.stands[0]
    }

    /// Whether the `len` bytes from `at` are the thread's own.
    fn has(&self, at: u64, len: usize) -> bool {
        at >= self.pages.start
            && (at.checked_add(len as u64)).is_some_and(|end| end <= self.pages.end)
    }

    fn read(&self, at: u64, len: usize) -> Option<Vec<u8>> {
        if !self.has(at, len) {
            return None;
        }
        let mut bytes = vec![0; len];
        (self.read)(at, &mut bytes).then_some(bytes)
    }

    fn write(&self, at: u64, bytes: &[u8]) -> bool {
        self.has(at, bytes.len()) && (self.write)(at, bytes)
    }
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
            &self.state.narrowed,
        ) == Decision::Host
    }

    /// The arguments of `call` as the thread's filter lets the handler make it.
    fn marked(&self, call: &Call) -> [u64; 6] {
        let entry = self.process.setup.list.entry(THIS, call.number);
        let by_descriptor =
            entry.is_some_and(|entry| matches!(entry.route, Route::Descriptor { .. }));
        marked(by_descriptor, call.arguments)
    }

    /// What `call` returns when it is a request to a device that no filter of the thread's lets
    /// run: it is not made then.
    fn refused(&self, call: &Call) -> Option<u64> {
        if call.number != libc::SYS_ioctl as u64 {
            return None;
        }
        crate::pass::refused_request(call.arguments[1]).map(failed)
    }

    /// Makes `made`, which is `call` as the host's kernel gets it, and with `waits` lets the kick in.
    /// As [`Trapped::open`].
    fn make(&self, call: &Call, made: &Call, waits: bool) -> (u64, bool) {
        if let Some(refused) = self.refused(call) {
            (refused, false)
        } else if waits {
            self.state.channel.waits_in(call, self.stack());
            let done = self.open(made);
            self.state.channel.waits_no_more();
            done
        } else {
            // SAFETY: the guest's kernel passed what the call uses, and no signal of the thread's waits
            // for such a call.
            (unsafe { raw(made.number, self.marked(made)) }, false)
        }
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
        let (mut result, mut kicked) = self.make(&call, &made, entry.waits);
        if result == failed(libc::EBADF) && right != 0 {
            // The guest's kernel took the descriptor back meanwhile, and decides what the call finds.
            // A device may say the same of what a request names: then the descriptor passes still.
            if right != IOCTL || !self.passes(&call) {
                return Some(Request::Syscall(call));
            }
            let (again, more) = self.make(&call, &made, entry.waits);
            (result, kicked) = (again, kicked || more);
        }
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
        words[1..].copy_from_slice(&self.marked(call));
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
        unsafe { own(libc::SYS_clock_gettime, clock) };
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
    let more = unsafe { on_descriptor(libc::SYS_pread64, next) };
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
    fn set_result(&mut self, result: u64) {
        self.result_is(result);
    }

    fn stands(&self) -> [u64; STANDS] {
        let context = std::ptr::from_ref(&*self.context) as u64;
        [context, self.state.guest_pointer, self.more()]
    }

    fn set_frame(&mut self, frame: &Frame) {
        self.set_registers(frame);
    }

    fn host(&mut self, call: &Call) -> u64 {
        if let Some(refused) = self.refused(call) {
            return refused;
        }
        self.state.channel.waits_in(call, self.stack());
        // SAFETY: the guest's kernel checked the call and asks the host's to carry it out.
        let result = unsafe { raw(call.number, self.marked(call)) };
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

    fn narrow(&mut self, narrowed: &Narrowed) -> u64 {
        // On the handler's own stack: the handler takes nothing from the heap.
        let mut room = [Instruction::statement(0, 0); NARROWING_MOST];
        let program = crate::pass::narrowing(&self.process.setup.list, THIS, narrowed, &mut room);
        let added = crate::pass::add(program);
        if added == 0 {
            self.state.narrowed.add_all(narrowed);
        }
        added
    }
}

extern "C" fn on_sigsys(_signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    let Some(process) = Process::get() else {
        return;
    };
    // SAFETY: the handler's own frame.
    let Some(state) = (unsafe { state_of(context) }) else {
        return;
    };
    let entering = std::mem::replace(&mut state.entering, false);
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
    let call = unsafe { trapped.call(info) };
    if entering {
        // The call [`enter`] made: the thread goes back behind it when it ends. The kernel's process
        // knows the host thread, which it had made.
        trapped.keep_home();
        return run(process, trapped, Request::Start { place: 0 });
    }
    let request = match call {
        Some(call) => trapped.judge(call),
        None => Some(cpu::OTHER_KIND),
    };
    match request {
        Some(request) => {
            if process.setup.rights_from_outside
                && matches!(&request, Request::Syscall(call) if changes_writing(call))
            {
                trapped.state.channel.kernel_changes();
            }
            if matches!(&request, Request::Syscall(call) if call.number == libc::SYS_munmap as u64)
            {
                trapped.state.unmaps(process.setup.moves_from_outside);
            }
            if matches!(&request, Request::Syscall(call) if closes(call, &process.descriptors())) {
                trapped.state.channel.descriptor_goes();
            }
            run(process, trapped, request)
        }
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
    // A thread that is about to tell the kernel that it is there, or that the kernel ended: it is on
    // its way there and back, and nobody waits to hear that it stopped.
    if state.entering || state.after != After::Run {
        return;
    }
    state.guest_pointer = process.cpu.thread_pointer();
    // SAFETY: from here to the end the host's own code runs, with the host's thread pointer.
    unsafe { process.cpu.set_thread_pointer(state.host_pointer) };
    let mut trapped = Trapped {
        process,
        state,
        // SAFETY: the handler's own frame, which nothing else reaches while it runs.
        context: unsafe { &mut *context.cast::<libc::ucontext_t>() },
    };
    // Also where the code is about to make a passed call: it does so once the guest's kernel lets
    // it run on. And wherever else the code is, the host's pages among it.
    let request = trapped.come_back().unwrap_or(Request::Stopped);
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
    // Before anything of the thread's is looked at: its handler below this one is using it.
    // SAFETY: the handler's own frame.
    if cpu::copy_failed(signal, unsafe { &mut *context.cast::<libc::ucontext_t>() }) {
        return;
    }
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
        state => host_fault(process, state.as_deref(), signal, unsafe { &*info }, at),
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
    trapped.state.foretell(signal, &request);
    run(process, trapped, request);
}

/// Whether the fault that `request` tells of is in memory that is changed from outside
/// ([`dsx_memory::outside`]), where the host tells one with SIGBUS. The kernel's process mends it by
/// itself when the program's own memory goes there, and not when a file's does. A program's next fault
/// there is mostly of the same kind as its last.
fn in_looked_after(signal: i32, request: &Request) -> bool {
    signal == libc::SIGBUS && matches!(request, Request::Memory { .. })
}

/// Whether `call` is one of mprotect() that changes no more than the right to write.
fn changes_writing(call: &Call) -> bool {
    const MPROTECT: u64 = libc::SYS_mprotect as u64;
    let rights = call.arguments[2] as i32;
    call.number == MPROTECT && rights & (libc::PROT_READ | libc::PROT_EXEC) == libc::PROT_READ
}

/// Whether `call` closes a descriptor that the host process has too, by what was passed to it.
fn closes(call: &Call, passed: &Descriptors) -> bool {
    // The kernel takes the low half of the number.
    call.number == libc::SYS_close as u64 && passed.rights(call.arguments[0] as u32 as u64) != 0
}

/// A fault of the host's own code, or of a thread that runs no guest code: the process says what
/// it was and ends. It leaves no core dump, which would go over all the addresses the process
/// keeps and take the host long. The thread pointer may be the guest's here, so nothing uses the
/// thread's own data.
fn host_fault(
    process: &Process,
    state: Option<&State>,
    signal: i32,
    info: &libc::siginfo_t,
    at: u64,
) -> ! {
    let mut line = [0u8; 256];
    let room = line.len();
    let mut rest = &mut line[..];
    // SAFETY: the signals of a fault have an address, 0 when the host's kernel sent one itself
    // (code 128).
    let address = unsafe { info.si_addr() } as u64;
    let _ = write!(
        rest,
        "the guest process cannot go on: signal {signal} (code {}) at {at:#x}, {:#x} from the \
         start of the host's pages, for address {address:#x}",
        info.si_code,
        at.wrapping_sub(process.setup.host.start),
    );
    let len = room - rest.len();
    if let (Some(state), Ok(text)) = (state, std::str::from_utf8(&line[..len])) {
        state.channel.say_last(&[text]);
    }
    ring_lost(process);
    end_process(LOST_STATUS)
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
        After::Run => {
            trapped.state.learn();
            back_to_guest(process, trapped.state)
        }
        After::End => {
            trapped.state.after = After::End;
            // Back where [`enter`] took the thread in, with the host's thread pointer, and the
            // registers its code had there.
            trapped.go_home();
        }
        After::Exit(status) => end_process(status),
        After::Lost(why) => lost(process, channel, why),
    }
}

/// Ends the process, which cannot go on: `why` is left on the thread's channel, and whoever writes down
/// what the process was doing hears of it first ([`ring_lost`]).
fn lost(process: &Process, channel: &Channel, why: &str) -> ! {
    channel.say_last(&["the guest process cannot go on: ", why]);
    ring_lost(process);
    end_process(LOST_STATUS)
}

/// Rings the bell with this thread's number in the upper half, and waits for the kernel's process
/// to end this one. Returns at once without a bell. The process cannot go on: no lock is let go of any
/// more.
fn ring_lost(process: &Process) {
    if process.setup.bell < 0 {
        return;
    }
    // SAFETY: plain values, and eight bytes of this frame's that live for the call.
    let rung = unsafe {
        let ring = own(libc::SYS_gettid, [0; 6]) << 32;
        let at = std::ptr::from_ref(&ring) as u64;
        let bell = process.setup.bell as u64;
        on_descriptor(libc::SYS_write, [bell, at, 8, 0, 0, 0])
    };
    if rung as i64 != 8 {
        return;
    }
    // Nobody wakes it, and only a signal ends one wait: the next begins then.
    let nothing = 0u32;
    let wait = (libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG) as u64;
    loop {
        // SAFETY: the word is this frame's, and lives for the call.
        unsafe {
            let at = std::ptr::from_ref(&nothing) as u64;
            own(libc::SYS_futex, [at, wait, 0, 0, 0, 0])
        };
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

    /// The process's own thread is woken early for what the kernel's process cannot change itself. In
    /// memory that is changed from outside the last fault tells which it is.
    #[test]
    fn nfr1_what_the_kernel_changes_itself_is_told_from_the_rest() {
        let memory = |write, execute| Request::Memory {
            address: 0x1000,
            write,
            execute,
        };
        for (write, execute) in [(true, false), (false, false), (false, true)] {
            let touch = memory(write, execute);
            assert!(in_looked_after(libc::SIGBUS, &touch));
            assert!(!in_looked_after(libc::SIGSEGV, &touch));
        }
        let call = |number: i64, rights: i32| Call {
            number: number as u64,
            arguments: [0x1000, 0x1000, rights as u64, 0, 0, 0],
            next: 0,
        };
        let (read, write, run) = (libc::PROT_READ, libc::PROT_WRITE, libc::PROT_EXEC);
        let mprotect = libc::SYS_mprotect;
        assert!(changes_writing(&call(mprotect, read)));
        assert!(changes_writing(&call(mprotect, read | write)));
        assert!(!changes_writing(&call(mprotect, read | run)));
        assert!(!changes_writing(&call(mprotect, libc::PROT_NONE)));
        assert!(!changes_writing(&call(libc::SYS_munmap, read)));
    }

    /// Whether the thread that changes the memory is left asleep at a fault is what the last one of
    /// the same kind needed, and no other fault says anything of it.
    #[test]
    fn nfr1_the_last_fault_tells_who_mends_the_next() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static ORDERS: AtomicU32 = AtomicU32::new(7);
        let channel = Channel::create(Channel::SPIN).unwrap();
        // SAFETY: a word of the test's own, for as long as it runs.
        unsafe { channel.wakes(ORDERS.as_ptr() as u64) };
        let mut state = State {
            channel,
            narrowed: Narrowed::NONE,
            guest_pointer: 0,
            host_pointer: 0,
            entering: false,
            kept: cpu::Kept::NEW,
            after: After::Run,
            mended: true,
            orders: None,
            empties: false,
            unmaps: false,
        };
        let mut fault = |signal, orders: u32| {
            let touch = Request::Memory {
                address: 0x1000,
                write: false,
                execute: false,
            };
            state.foretell(signal, &touch);
            ORDERS.fetch_add(orders, Ordering::Relaxed);
            state.learn();
            state.mended
        };
        assert!(fault(libc::SIGBUS, 0));
        assert!(!fault(libc::SIGBUS, 2));
        assert!(!fault(libc::SIGSEGV, 0));
        assert!(!fault(libc::SIGBUS, 1));
        assert!(fault(libc::SIGBUS, 0));
        assert!(fault(libc::SIGSEGV, 1));
    }

    /// The thread that has the process's descriptors is woken for one that is there alone.
    #[test]
    fn nfr1_only_a_descriptor_that_was_passed_has_its_thread_woken() {
        let mut page = [0u64; crate::pass::DESCRIPTORS_LEN / 8];
        // SAFETY: as long as the table, aligned to its words, and only this test's.
        let passed = unsafe { Descriptors::at(page.as_mut_ptr().cast()) };
        passed.set(7, crate::pass::READ_AT);
        let call = |number: libc::c_long, descriptor: u64| Call {
            number: number as u64,
            arguments: [descriptor, 0, 0, 0, 0, 0],
            next: 0,
        };
        assert!(closes(&call(libc::SYS_close, 7), &passed));
        assert!(closes(&call(libc::SYS_close, 7 | 1 << 32), &passed));
        assert!(!closes(&call(libc::SYS_close, 8), &passed));
        assert!(!closes(&call(libc::SYS_close, u64::MAX), &passed));
        assert!(!closes(&call(libc::SYS_read, 7), &passed));
        passed.set(7, 0);
        assert!(!closes(&call(libc::SYS_close, 7), &passed));
    }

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
