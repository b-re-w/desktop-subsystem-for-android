//! Interrupts that reach a processor of the kernel while it runs the kernel's own code.
//!
//! A processor of the kernel is a host thread, and an interrupt is a bit in that processor's
//! word ([`crate::time`]). The kernel looks at its word when it turns interrupts on, and a
//! processor that waits in the host or runs a guest's code is brought back for it. One that
//! runs the kernel's own code with interrupts on is brought to it here, as a machine's
//! processor is between two instructions: a processor that spins until another one answers
//! would otherwise wait for ever, and a task could never be preempted in the kernel.
//!
//! The thread is stopped where it is ([`reach`]). If it is in the kernel's code and takes
//! interrupts, its registers go on its stack as the kernel's `struct pt_regs`, below the flags
//! and the address it was at, and it goes on at the kernel's entry for interrupts
//! (`kernel/interrupt.S`), which hands them back when the interrupts are handled.
//!
//! A thread in the host is not stopped: whenever it goes back into the kernel's code, it goes
//! through [`dsx_kernel_back`], which looks at the processor's word after the processor counts
//! as out of the host, and takes what waits there. So whatever a thread was doing when the
//! interrupt came, it takes it before it runs any more of the kernel's code with interrupts
//! on.

use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, RwLock};

#[cfg_attr(windows, path = "interrupt.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "interrupt.linux.rs")]
mod host;

/// A thread's registers, in the order of the kernel's `struct pt_regs`.
pub(crate) type Frame = [u64; FRAME];
pub(crate) const FRAME: usize = 21;
pub(crate) const R15: usize = 0;
pub(crate) const R14: usize = 1;
pub(crate) const R13: usize = 2;
pub(crate) const R12: usize = 3;
pub(crate) const BP: usize = 4;
pub(crate) const BX: usize = 5;
pub(crate) const R11: usize = 6;
pub(crate) const R10: usize = 7;
pub(crate) const R9: usize = 8;
pub(crate) const R8: usize = 9;
pub(crate) const AX: usize = 10;
pub(crate) const CX: usize = 11;
pub(crate) const DX: usize = 12;
pub(crate) const SI: usize = 13;
pub(crate) const DI: usize = 14;
pub(crate) const ORIG_AX: usize = 15;
pub(crate) const IP: usize = 16;
pub(crate) const CS: usize = 17;
pub(crate) const FLAGS: usize = 18;
pub(crate) const SP: usize = 19;
pub(crate) const SS: usize = 20;
const FRAME_BYTES: u64 = FRAME as u64 * 8;

/// A kernel stack is this long, at a multiple of it in the kernel's memory, and its last words
/// say whether its processor takes interrupts and which processor that is (`asm/stack.h`).
const STACK: u64 = 16 << 10;
const IRQS_ON_AT: u64 = 2 * 8;
const PROCESSOR_AT: u64 = 3 * 8;

// What the kernel told of its entry for interrupts ([`told`]): 0 until it does.
static ENTRY: AtomicU64 = AtomicU64::new(0);
static ON: AtomicU64 = AtomicU64::new(0);
static OUT: AtomicU64 = AtomicU64::new(0);
static OUT_FLAGS: AtomicU64 = AtomicU64::new(0);
static OUT_RETURN: AtomicU64 = AtomicU64::new(0);

// The kernel's memory, its image's code and the range of the code it makes, while it runs.
// [`dsx_kernel_back`] reads the memory's place and size, and the next three words, itself.
static MEMORY: AtomicU64 = AtomicU64::new(0);
static MEMORY_SIZE: AtomicU64 = AtomicU64::new(0);
static CODE: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static MADE: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
// For each processor: whether its thread is in the host, its word of waiting interrupts, and
// how many processors there are.
static IN_HOST: AtomicPtr<AtomicBool> = AtomicPtr::new(std::ptr::null_mut());
static PENDING: AtomicPtr<AtomicU64> = AtomicPtr::new(std::ptr::null_mut());
static COUNT: AtomicU64 = AtomicU64::new(0);

static INTERRUPTS: AtomicPtr<Interrupts> = AtomicPtr::new(std::ptr::null_mut());
/// Held to read [`INTERRUPTS`] from a thread that is not one of the kernel's processors, which
/// may run on after the kernel ends; held to write while it goes.
static LIVES: RwLock<()> = RwLock::new(());

/// What this module keeps of a kernel while it runs.
pub(crate) struct Interrupts {
    in_host: Box<[AtomicBool]>,
    /// The host thread of each processor, once it has entered the kernel. Held while the
    /// thread is stopped, so that one thread at a time brings it to an interrupt.
    threads: Box<[Mutex<Option<host::Thread>>]>,
    /// For each processor, where the kernel goes on after a fault it may go on from, and its
    /// stack pointer: [`resume`] has the thread find them there.
    resumes: Box<[[AtomicU64; 2]]>,
    _host: host::Installed,
}

impl Interrupts {
    /// Brings `processors` processors of a kernel in `memory`, whose image's code is `code`
    /// and which makes code in `made`, to the interrupts in their words at `pending`, from now
    /// until this is dropped.
    pub(crate) fn new(
        memory: Range<u64>,
        code: Range<u64>,
        made: Range<u64>,
        pending: *const AtomicU64,
        processors: usize,
    ) -> io::Result<Box<Interrupts>> {
        let interrupts = Box::new(Interrupts {
            in_host: (0..processors).map(|_| AtomicBool::new(false)).collect(),
            threads: (0..processors).map(|_| Mutex::new(None)).collect(),
            resumes: (0..processors)
                .map(|_| [AtomicU64::new(0), AtomicU64::new(0)])
                .collect(),
            _host: host::Installed::new()?,
        });
        CODE[0].store(code.start, Ordering::Release);
        CODE[1].store(code.end, Ordering::Release);
        MADE[0].store(made.start, Ordering::Release);
        MADE[1].store(made.end, Ordering::Release);
        IN_HOST.store(interrupts.in_host.as_ptr().cast_mut(), Ordering::Release);
        PENDING.store(pending.cast_mut(), Ordering::Release);
        COUNT.store(processors as u64, Ordering::Release);
        MEMORY.store(memory.start, Ordering::Release);
        MEMORY_SIZE.store(memory.end - memory.start, Ordering::Release);
        INTERRUPTS.store(
            std::ptr::from_ref(&*interrupts).cast_mut(),
            Ordering::Release,
        );
        Ok(interrupts)
    }
}

impl Drop for Interrupts {
    fn drop(&mut self) {
        let _going = LIVES.write().unwrap_or_else(|held| held.into_inner());
        INTERRUPTS.store(std::ptr::null_mut(), Ordering::Release);
        MEMORY_SIZE.store(0, Ordering::Release);
        COUNT.store(0, Ordering::Release);
        ENTRY.store(0, Ordering::Release);
        IN_HOST.store(std::ptr::null_mut(), Ordering::Release);
        PENDING.store(std::ptr::null_mut(), Ordering::Release);
    }
}

/// For the kernel's processors, which have all left the kernel before it goes, and for threads
/// that hold [`LIVES`].
fn interrupts() -> Option<&'static Interrupts> {
    // SAFETY: `INTERRUPTS` points at the `Interrupts` of the kernel that runs, which the `run`
    // that made it drops after every processor has left the kernel, under `LIVES`.
    unsafe { INTERRUPTS.load(Ordering::Acquire).as_ref() }
}

fn slot(processor: usize) -> Option<MutexGuard<'static, Option<host::Thread>>> {
    let thread = interrupts()?.threads.get(processor)?;
    Some(thread.lock().unwrap_or_else(|held| held.into_inner()))
}

/// The kernel says where its code takes an interrupt: its host call `interrupt_entry`.
pub(crate) fn told(entry: u64, on: u64, out: u64, flags: u64, ret: u64) {
    ON.store(on, Ordering::Release);
    OUT.store(out, Ordering::Release);
    OUT_FLAGS.store(flags, Ordering::Release);
    OUT_RETURN.store(ret, Ordering::Release);
    ENTRY.store(entry, Ordering::Release);
}

/// The calling thread is the kernel's processor `processor` until this is dropped.
pub(crate) struct Begun {
    processor: usize,
}

/// Makes the calling thread one that is brought to the interrupts of `processor`.
pub(crate) fn begin(processor: usize) -> Option<Begun> {
    let mut slot = slot(processor)?;
    *slot = Some(host::Thread::current()?);
    Some(Begun { processor })
}

impl Drop for Begun {
    fn drop(&mut self) {
        if let Some(mut slot) = slot(self.processor) {
            *slot = None;
        }
    }
}

/// Called on a task's stack of the kernel by each of the kernel's calls into the host, before
/// it moves to the host thread's stack: the processor is in the host until it is back through
/// [`dsx_kernel_back`]. It reads two words and writes one.
pub(crate) extern "sysv64" fn call_entered() -> u64 {
    if let Some(flag) =
        interrupts().and_then(|interrupts| interrupts.in_host.get(crate::time::processor()))
    {
        flag.store(true, Ordering::Relaxed);
    }
    crate::start::entered_from()
}

/// An interrupt waits for `processor`: if its thread runs the kernel's code, it is brought to
/// it. The bit is set before this is called.
pub(crate) fn reach(processor: usize) {
    let _alive = LIVES.read().unwrap_or_else(|held| held.into_inner());
    let Some(interrupts) = interrupts() else {
        return;
    };
    // A thread in the host looks at its word before it runs the kernel's code again. The bit
    // was set before this reads, and the thread counts as out of the host before it looks.
    if interrupts
        .in_host
        .get(processor)
        .is_none_or(|flag| flag.load(Ordering::SeqCst))
    {
        return;
    }
    if let Some(slot) = slot(processor) {
        if let Some(thread) = slot.as_ref() {
            host::reach(thread);
        }
    }
}

/// Where the thread of a processor of the kernel, stopped with `frame`, goes on so that it
/// takes the interrupts that wait: the address and the stack pointer it gets. `None` when it
/// goes on as it was: it is not in the kernel's code, the kernel's code has interrupts off,
/// or the thread is on its way back from the host and looks at its word itself.
///
/// Nothing here takes a lock or allocates: the thread may be stopped anywhere.
pub(crate) fn bring(frame: &Frame) -> Option<(u64, u64)> {
    let entry = ENTRY.load(Ordering::Acquire);
    if entry == 0 {
        return None;
    }
    let ip = frame[IP];
    let sp = frame[SP];
    let back = |label: unsafe extern "sysv64" fn()| label as *const () as u64;
    // On its way back from the host, after it counts as out of the host and before the
    // kernel's code: it looks at its word again from the start.
    if (back(dsx_kernel_back_cleared)..back(dsx_kernel_back_last)).contains(&ip) {
        return Some((back(dsx_kernel_back_check), sp));
    }
    let mut state = *frame;
    let on = ON.load(Ordering::Acquire);
    let out = OUT.load(Ordering::Acquire);
    if ip == back(dsx_kernel_back_last) {
        // What the kernel had is on the stack, as the way back pushed it.
        state[DX] = word(sp)?;
        state[CX] = word(sp + 8)?;
        state[AX] = word(sp + 16)?;
        state[FLAGS] = word(sp + 24)?;
        state[IP] = word(sp + 32)?;
        state[SP] = sp + 40;
    } else if ip == back(dsx_kernel_back_flags) || ip == OUT_FLAGS.load(Ordering::Acquire) {
        state[FLAGS] = word(sp)?;
        state[IP] = word(sp + 8)?;
        state[SP] = sp + 16;
    } else if ip == back(dsx_kernel_back_return) || ip == OUT_RETURN.load(Ordering::Acquire) {
        state[IP] = word(sp)?;
        state[SP] = sp + 8;
    } else if (on..out).contains(&ip) {
        // The kernel's entry for interrupts, with its record still whole at the stack
        // pointer: it starts again with that one.
        let end = stack_end(sp)?;
        set_word(end - IRQS_ON_AT, 0);
        return Some((entry, sp));
    } else if ip == out {
        // The record is given back and the stack pointer is the one the code had.
        state[IP] = word(sp - 8)?;
        state[FLAGS] = word(sp - 16)?;
    } else if !kernel_code(ip) {
        return None;
    }
    let record = record(&mut state)?;
    Some((entry, record))
}

/// What a thread had before it was sent to the kernel's entry for interrupts, when the host
/// reports a fault of the thread at the entry itself, with its stack pointer at `sp`: the
/// record there, and its processor takes interrupts again as it did. `None` for a fault
/// anywhere else.
///
/// The entry's first instructions touch no memory, so no fault comes from there. A host that
/// stops a thread from another one may stop it while the host's kernel still handles a fault
/// of the thread's instruction, and the address and stack pointer that [`bring`] gives it then
/// reach the fault's report in place of the instruction's. The fault is the one of the
/// instruction in the record, which is whole at `sp`: nothing below the record touches it.
/// A host that brings a thread to its interrupts from the thread's own handler has no such
/// fault.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn before_entry(ip: u64, sp: u64) -> Option<Frame> {
    let entry = ENTRY.load(Ordering::Acquire);
    if entry == 0 || ip != entry {
        return None;
    }
    let end = stack_end(sp)?;
    let mut frame = [0; FRAME];
    for (index, value) in frame.iter_mut().enumerate() {
        *value = word(sp + index as u64 * 8)?;
    }
    set_word(end - IRQS_ON_AT, 1);
    Some(frame)
}

/// Writes `state`, of the kernel's code with its stack pointer, as the kernel's entry for
/// interrupts reads it, and turns the processor's interrupts off: where the record begins.
/// `None` when the processor does not take interrupts now, or its stack has no room.
fn record(state: &mut Frame) -> Option<u64> {
    let sp = state[SP];
    let end = stack_end(sp)?;
    if word(end - IRQS_ON_AT)? == 0 {
        return None;
    }
    let at = (sp - 16 - FRAME_BYTES) & !15;
    if at < end - STACK {
        return None;
    }
    set_word(sp - 8, state[IP]);
    set_word(sp - 16, state[FLAGS]);
    state[ORIG_AX] = u64::MAX;
    state[CS] = 0;
    state[SS] = 0;
    for (index, value) in state.iter().enumerate() {
        set_word(at + index as u64 * 8, *value);
    }
    set_word(end - IRQS_ON_AT, 0);
    Some(at)
}

/// A fault in the kernel's code that the kernel goes on from, at `ip` with its stack pointer
/// at `sp`: where the thread goes on instead, with its stack pointer, so that it comes back
/// into the kernel's code through [`dsx_kernel_back`]. The thread is in the host's handler of
/// the fault, on the kernel's stack, so nothing is written on that.
pub(crate) fn resume(ip: u64, sp: u64) -> Option<(u64, u64)> {
    let interrupts = interrupts()?;
    stack_end(sp)?;
    let at = interrupts.resumes.get(crate::time::processor())?;
    at[0].store(ip, Ordering::Relaxed);
    at[1].store(sp, Ordering::Relaxed);
    Some((dsx_kernel_resume as *const () as u64, at.as_ptr() as u64))
}

fn kernel_code(ip: u64) -> bool {
    let within = |range: &[AtomicU64; 2]| {
        (range[0].load(Ordering::Acquire)..range[1].load(Ordering::Acquire)).contains(&ip)
    };
    within(&CODE) || within(&MADE)
}

/// The end of the kernel stack that `sp` is on, if it is in the kernel's memory.
fn stack_end(sp: u64) -> Option<u64> {
    let base = MEMORY.load(Ordering::Acquire);
    let offset = sp.checked_sub(base)?;
    if offset >= MEMORY_SIZE.load(Ordering::Acquire) {
        return None;
    }
    Some(base + (offset | (STACK - 1)) + 1)
}

/// The word of the kernel's memory at `at`.
fn word(at: u64) -> Option<u64> {
    let base = MEMORY.load(Ordering::Acquire);
    let offset = at.checked_sub(base)?;
    if offset.checked_add(8)? > MEMORY_SIZE.load(Ordering::Acquire) || at % 8 != 0 {
        return None;
    }
    // SAFETY: the word is in the kernel's memory, which is this process's and committed where
    // the kernel's stacks are.
    Some(unsafe { std::ptr::read_volatile(at as *const u64) })
}

fn set_word(at: u64, value: u64) {
    if word(at).is_some() {
        // SAFETY: as for `word`.
        unsafe { std::ptr::write_volatile(at as *mut u64, value) };
    }
}

extern "sysv64" {
    /// The way of every call of the kernel's into the host back into the kernel's code, with
    /// the stack pointer where the kernel had it and the address to go on at on top. It keeps
    /// every register.
    pub(crate) fn dsx_kernel_back();
    fn dsx_kernel_back_check();
    fn dsx_kernel_back_cleared();
    fn dsx_kernel_back_last();
    fn dsx_kernel_back_flags();
    fn dsx_kernel_back_return();
    /// The way of a fault's handler back into the kernel's code ([`resume`]).
    fn dsx_kernel_resume();
}

// The processor counts as out of the host (it was in it since `call_entered`), then looks at
// its word. Nothing waits: it goes on in the kernel's code. Something does, and its interrupts
// are on: it writes the record that the host writes for a thread it stops (`record`) and goes
// to the kernel's entry for interrupts. Its interrupts are off: the kernel takes what waits
// when it turns them on.
//
// From `cleared` to `last` the host has a thread that it stops start looking again, at `check`;
// at `last`, `flags` and `ret` it takes the kernel's registers from the stack. The way to the
// kernel's entry comes after `ret`, so it is not looked at again: it goes there anyway.
std::arch::global_asm!(
    ".globl {back}",
    "{back}:",
    "pushfq",
    "push rax",
    "push rcx",
    "push rdx",
    ".globl {check}",
    "{check}:",
    // The end of the kernel's stack, which says which processor this is. On the host's own
    // stack, where the kernel's first instructions run, there is nothing to look at.
    "mov rax, rsp",
    "sub rax, qword ptr [rip + {memory}]",
    "cmp rax, qword ptr [rip + {memory_size}]",
    "jae 2f",
    "or rax, {stack_mask}",
    "add rax, qword ptr [rip + {memory}]",
    "lea rax, [rax + 1]",
    "mov rdx, qword ptr [rax - {processor_at}]",
    "cmp rdx, qword ptr [rip + {count}]",
    "jae 2f",
    "mov rcx, qword ptr [rip + {in_host}]",
    "xor eax, eax",
    "xchg byte ptr [rcx + rdx], al",
    ".globl {cleared}",
    "{cleared}:",
    "mov rcx, qword ptr [rip + {pending}]",
    "cmp qword ptr [rcx + rdx * 8], 0",
    "jne 3f",
    "2:",
    "mov rdx, qword ptr [rsp]",
    "mov rcx, qword ptr [rsp + 8]",
    "mov rax, qword ptr [rsp + 16]",
    ".globl {last}",
    "{last}:",
    "lea rsp, [rsp + 24]",
    ".globl {flags}",
    "{flags}:",
    "popfq",
    ".globl {ret}",
    "{ret}:",
    "ret",
    // Something waits. The stack holds rdx, rcx, rax, the flags and where the kernel goes on.
    "3:",
    "mov rax, rsp",
    "mov rcx, qword ptr [rip + {memory}]",
    "sub rax, rcx",
    "or rax, {stack_mask}",
    "lea rax, [rax + rcx + 1]",
    "cmp qword ptr [rax - {irqs_on_at}], 0",
    "je 2b",
    "lea rdx, [rsp - {frame_bytes}]",
    "and rdx, -16",
    "lea rcx, [rax - {stack}]",
    "cmp rdx, rcx",
    "jb 2b",
    "mov qword ptr [rax - {irqs_on_at}], 0",
    "mov rax, rdx",
    "mov qword ptr [rax + {r15}], r15",
    "mov qword ptr [rax + {r14}], r14",
    "mov qword ptr [rax + {r13}], r13",
    "mov qword ptr [rax + {r12}], r12",
    "mov qword ptr [rax + {bp}], rbp",
    "mov qword ptr [rax + {bx}], rbx",
    "mov qword ptr [rax + {r11}], r11",
    "mov qword ptr [rax + {r10}], r10",
    "mov qword ptr [rax + {r9}], r9",
    "mov qword ptr [rax + {r8}], r8",
    "mov rcx, qword ptr [rsp + 16]",
    "mov qword ptr [rax + {ax}], rcx",
    "mov rcx, qword ptr [rsp + 8]",
    "mov qword ptr [rax + {cx}], rcx",
    "mov rcx, qword ptr [rsp]",
    "mov qword ptr [rax + {dx}], rcx",
    "mov qword ptr [rax + {si}], rsi",
    "mov qword ptr [rax + {di}], rdi",
    "mov qword ptr [rax + {orig_ax}], -1",
    "mov rcx, qword ptr [rsp + 32]",
    "mov qword ptr [rax + {ip}], rcx",
    "mov qword ptr [rax + {cs}], 0",
    "mov rcx, qword ptr [rsp + 24]",
    "mov qword ptr [rax + {flags_at}], rcx",
    "lea rcx, [rsp + 40]",
    "mov qword ptr [rax + {sp}], rcx",
    "mov qword ptr [rax + {ss}], 0",
    "mov rsp, rax",
    "jmp qword ptr [rip + {entry}]",
    // A fault's handler left where the kernel goes on and its stack pointer at the stack
    // pointer, in a place of the host's own. It puts the first on top of the second and goes
    // back as a call does, with every register and the flags as they were.
    ".globl {resume}",
    "{resume}:",
    "xchg rax, qword ptr [rsp + 8]",
    "lea rax, [rax - 8]",
    "pop qword ptr [rax]",
    "xchg rax, qword ptr [rsp]",
    "pop rsp",
    "jmp {back}",
    back = sym dsx_kernel_back,
    check = sym dsx_kernel_back_check,
    cleared = sym dsx_kernel_back_cleared,
    last = sym dsx_kernel_back_last,
    flags = sym dsx_kernel_back_flags,
    ret = sym dsx_kernel_back_return,
    resume = sym dsx_kernel_resume,
    memory = sym MEMORY,
    memory_size = sym MEMORY_SIZE,
    count = sym COUNT,
    in_host = sym IN_HOST,
    pending = sym PENDING,
    entry = sym ENTRY,
    stack_mask = const STACK - 1,
    stack = const STACK,
    processor_at = const PROCESSOR_AT,
    irqs_on_at = const IRQS_ON_AT,
    frame_bytes = const FRAME_BYTES,
    r15 = const R15 * 8,
    r14 = const R14 * 8,
    r13 = const R13 * 8,
    r12 = const R12 * 8,
    bp = const BP * 8,
    bx = const BX * 8,
    r11 = const R11 * 8,
    r10 = const R10 * 8,
    r9 = const R9 * 8,
    r8 = const R8 * 8,
    ax = const AX * 8,
    cx = const CX * 8,
    dx = const DX * 8,
    si = const SI * 8,
    di = const DI * 8,
    orig_ax = const ORIG_AX * 8,
    ip = const IP * 8,
    cs = const CS * 8,
    flags_at = const FLAGS * 8,
    sp = const SP * 8,
    ss = const SS * 8,
);

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests share the words above.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// Two kernel stacks of memory, as the kernel's would be, and labels of its code.
    struct Kernel {
        memory: Vec<u64>,
        base: u64,
    }

    const CODE_AT: u64 = 0x10_0000;
    const ENTRY_AT: u64 = CODE_AT + 0x100;
    const ON_AT: u64 = ENTRY_AT + 0x20;
    const OUT_AT: u64 = ENTRY_AT + 0x60;
    const OUT_FLAGS_AT: u64 = OUT_AT + 4;
    const OUT_RETURN_AT: u64 = OUT_AT + 5;

    impl Kernel {
        fn new() -> Kernel {
            let mut memory = vec![0u64; (3 * STACK / 8) as usize];
            let start = memory.as_mut_ptr() as u64;
            let base = (start + STACK - 1) & !(STACK - 1);
            MEMORY.store(base, Ordering::Release);
            MEMORY_SIZE.store(2 * STACK, Ordering::Release);
            CODE[0].store(CODE_AT, Ordering::Release);
            CODE[1].store(CODE_AT + 0x1000, Ordering::Release);
            told(ENTRY_AT, ON_AT, OUT_AT, OUT_FLAGS_AT, OUT_RETURN_AT);
            Kernel { memory, base }
        }

        /// The end of the first stack, with its interrupts on or off.
        fn stack(&self, irqs_on: bool) -> u64 {
            let end = self.base + STACK;
            set_word(end - IRQS_ON_AT, u64::from(irqs_on));
            end
        }
    }

    impl Drop for Kernel {
        fn drop(&mut self) {
            ENTRY.store(0, Ordering::Release);
            MEMORY_SIZE.store(0, Ordering::Release);
            CODE[1].store(0, Ordering::Release);
            self.memory.clear();
        }
    }

    fn frame(ip: u64, sp: u64) -> Frame {
        let mut frame = [0; FRAME];
        for (index, value) in frame.iter_mut().enumerate() {
            *value = 0x1000 + index as u64;
        }
        frame[IP] = ip;
        frame[SP] = sp;
        frame[FLAGS] = 0x246;
        frame
    }

    #[test]
    fn fr48_kernel_code_with_interrupts_on_is_brought_to_them() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let kernel = Kernel::new();
        let end = kernel.stack(true);
        let sp = end - 1024 - 8;
        let (ip, record) = bring(&frame(CODE_AT + 0x500, sp)).expect("brought");
        assert_eq!(ip, ENTRY_AT);
        assert_eq!(record % 16, 0);
        assert!(record + FRAME_BYTES <= sp - 16);
        // Below the stack pointer, the flags and the address, as a call would leave them.
        assert_eq!(word(sp - 8), Some(CODE_AT + 0x500));
        assert_eq!(word(sp - 16), Some(0x246));
        // The record is the code's registers, with its stack pointer and no segment.
        assert_eq!(word(record + AX as u64 * 8), Some(0x1000 + AX as u64));
        assert_eq!(word(record + R15 as u64 * 8), Some(0x1000 + R15 as u64));
        assert_eq!(word(record + SP as u64 * 8), Some(sp));
        assert_eq!(word(record + CS as u64 * 8), Some(0));
        assert_eq!(word(record + ORIG_AX as u64 * 8), Some(u64::MAX));
        // And the processor's interrupts are off until the kernel turns them on.
        assert_eq!(word(end - IRQS_ON_AT), Some(0));
    }

    #[test]
    fn fr48_kernel_code_with_interrupts_off_goes_on() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let kernel = Kernel::new();
        let end = kernel.stack(false);
        assert_eq!(bring(&frame(CODE_AT + 0x500, end - 512)), None);
    }

    #[test]
    fn fr48_code_that_is_not_the_kernels_goes_on() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let kernel = Kernel::new();
        let end = kernel.stack(true);
        assert_eq!(bring(&frame(CODE_AT + 0x2000, end - 512)), None);
        // Nor on a stack that is not the kernel's.
        assert_eq!(
            bring(&frame(CODE_AT + 0x500, kernel.base + 4 * STACK)),
            None
        );
        assert_eq!(word(end - IRQS_ON_AT), Some(1));
    }

    #[test]
    fn fr48_the_entry_for_interrupts_starts_again_with_its_record() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let kernel = Kernel::new();
        let end = kernel.stack(true);
        let record = (end - 2048) & !15;
        assert_eq!(bring(&frame(ON_AT + 8, record)), Some((ENTRY_AT, record)));
        assert_eq!(word(end - IRQS_ON_AT), Some(0));
    }

    #[test]
    fn fr48_the_entry_for_interrupts_at_its_end_makes_one_record_where_the_last_was() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let kernel = Kernel::new();
        let end = kernel.stack(true);
        let sp = end - 1024;
        set_word(sp - 8, CODE_AT + 0x700);
        set_word(sp - 16, 0x202);
        let first = (sp - 16 - FRAME_BYTES) & !15;
        // At its last three instructions, the stack pointer is the code's, 16 or 8 below it.
        // Before the last, the flags are still on the stack; at it, in the register.
        for (ip, at, flags) in [
            (OUT_AT, sp, 0x202),
            (OUT_FLAGS_AT, sp - 16, 0x202),
            (OUT_RETURN_AT, sp - 8, 0x246),
        ] {
            kernel.stack(true);
            set_word(sp - 16, 0x202);
            let (entry, record) = bring(&frame(ip, at)).expect("brought");
            assert_eq!((entry, record), (ENTRY_AT, first));
            assert_eq!(word(record + IP as u64 * 8), Some(CODE_AT + 0x700));
            assert_eq!(word(record + SP as u64 * 8), Some(sp));
            assert_eq!(word(record + FLAGS as u64 * 8), Some(flags));
            assert_eq!(word(sp - 8), Some(CODE_AT + 0x700));
        }
    }

    #[test]
    fn nfr5_a_fault_reported_at_the_entry_for_interrupts_is_the_recorded_instructions() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let kernel = Kernel::new();
        let end = kernel.stack(true);
        let sp = end - 1024 - 8;
        let before = frame(CODE_AT + 0x500, sp);
        let (ip, record) = bring(&before).expect("brought");
        assert_eq!(word(end - IRQS_ON_AT), Some(0));
        let mut recorded = before;
        recorded[ORIG_AX] = u64::MAX;
        recorded[CS] = 0;
        recorded[SS] = 0;
        assert_eq!(before_entry(ip, record), Some(recorded));
        // The processor takes interrupts as it did before it was stopped.
        assert_eq!(word(end - IRQS_ON_AT), Some(1));
        // A fault anywhere else is the instruction's own.
        assert_eq!(before_entry(ip + 1, record), None);
        assert_eq!(before_entry(CODE_AT + 0x500, sp), None);
    }

    #[test]
    fn fr48_a_thread_on_its_way_back_from_the_host_looks_again() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let kernel = Kernel::new();
        let end = kernel.stack(true);
        let cleared = dsx_kernel_back_cleared as *const () as u64;
        let check = dsx_kernel_back_check as *const () as u64;
        assert_eq!(bring(&frame(cleared, end - 512)), Some((check, end - 512)));
        // At its last instruction it is as good as in the kernel's code.
        let sp = end - 1024;
        set_word(sp, CODE_AT + 0x40);
        let ret = dsx_kernel_back_return as *const () as u64;
        let (entry, record) = bring(&frame(ret, sp)).expect("brought");
        assert_eq!(entry, ENTRY_AT);
        assert_eq!(word(record + IP as u64 * 8), Some(CODE_AT + 0x40));
        assert_eq!(word(record + SP as u64 * 8), Some(sp + 8));
    }
}
