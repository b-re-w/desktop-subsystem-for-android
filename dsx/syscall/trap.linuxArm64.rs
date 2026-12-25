//! What the trap has of an ARM64 processor: `svc`, TPIDR_EL0, the registers and the records of a
//! signal's frame, the processor's exceptions as the host's kernel tells a handler, and the
//! single step, which the host's kernel does not let a program turn on for itself.

use super::{read_own, Trapped, Waiting, SIGNAL_STACK};
use crate::aarch64::{
    self, abort, FPSIMD_MAGIC, FPSIMD_RECORD, FRAME_PC, FRAME_PSTATE, FRAME_SP, FRAME_TPIDR,
    PSTATE_SS, PSTATE_USER, RECORDS_MOST, SVE_HEAD, SVE_LENGTH_MOST, SVE_MAGIC,
};
use crate::channel::{Call, Frame, Request};
use crate::pass::{first_argument, Processor, MARKED};
use crate::step::{step, Copied, Step, PASSED, SLOT, TAKEN};
use std::arch::{asm, global_asm};

/// The processor whose calls the trap takes.
pub(super) const THIS: Processor = Processor::Arm64;

/// What the guest's kernel hears of a call of another processor's kind (a 32-bit one's): an
/// instruction its processor does not have.
pub(super) const OTHER_KIND: Request = Request::Exception {
    syndrome: UNKNOWN,
    address: 0,
};

/// How many bytes of a guest thread's signal stack the host's kernel may put a frame in. Above
/// them is the room a frame grows into when the guest's kernel gives the thread SVE registers and
/// the host's kernel, which leaves them out where a thread has none in use, made it none.
pub(super) const HANDLER_STACK: usize = SIGNAL_STACK - STATE_AT as usize - FRAME_GROWTH;
const FRAME_GROWTH: usize = 3 * 4096;
const _: () = assert!(
    FPSIMD_RECORD + OTHERS_MOST + EXTRA_LEN + END_LEN + RECORDS_MOST - FPSIMD_RECORD + END_LEN
        <= RESERVED_LEN + FRAME_GROWTH
);

/// Where in a thread's signal stack its [`super::State`] is, and the handler's stack from there on: the
/// page before it is the one of [`CODE_AT`] that may be written.
pub(super) const STATE_AT: u64 = 4096;

/// Where in a thread's signal stack a page is that shows the second page of its channel's file and may
/// be run and not written. The first page of the signal stack shows it too and may be written and not
/// run: it is right behind the channel's, as in the file, so the two are one mapping. The guest's instructions that run out of their place are there, a thread's slot.
///
/// Whoever writes there writes code that runs, the guest's own code too. The guest's kernel may have
/// refused the program code that it wrote itself (SELinux' `execmem`); it is no boundary against
/// one that does this.
pub const CODE_AT: Option<u64> = Some(STATE_AT + SLOT_AT);

/// What the trap has to know of the processor: nothing.
pub(super) struct Host;

/// The length of the calling thread's SVE registers in bytes, `None` where the processor or the
/// host's kernel has none. Every thread of the process has it.
pub fn sve_length() -> Option<u16> {
    const PR_SVE_GET_VL: libc::c_int = 51;
    const LENGTH: libc::c_int = 0xffff;
    // SAFETY: plain values; the call only reads the thread's own state.
    let got = unsafe { libc::prctl(PR_SVE_GET_VL, 0, 0, 0, 0) };
    // The length is in the low 16 bits, and flags are above it.
    (got > 0)
        .then_some((got & LENGTH) as u16)
        .filter(|length| (16..=SVE_LENGTH_MOST).contains(length))
}

impl Host {
    pub(super) fn new() -> Self {
        Self
    }

    /// The thread's own data as the running code has it: TPIDR_EL0.
    pub(super) fn thread_pointer(&self) -> u64 {
        let at: u64;
        // SAFETY: a register user code may read.
        unsafe { asm!("mrs {}, tpidr_el0", out(reg) at, options(nostack, preserves_flags)) };
        at
    }

    /// # Safety
    ///
    /// Nothing of the host's code that runs after this, up to the next change, uses the thread's
    /// own data unless `at` is the host's.
    pub(super) unsafe fn set_thread_pointer(&self, at: u64) {
        // SAFETY: a register user code may write; the caller's contract for what follows.
        unsafe { asm!("msr tpidr_el0, {}", in(reg) at, options(nostack, preserves_flags)) };
    }
}

// Where a handler returns to: `rt_sigreturn`, marked as the filter wants it.
global_asm!(
    ".pushsection .text.dsx_signal_return, \"ax\", @progbits",
    ".balign 4",
    ".hidden dsx_signal_return",
    ".globl dsx_signal_return",
    ".type dsx_signal_return, @function",
    // What unwinds the stack looks at the instruction before a return address.
    "nop",
    "dsx_signal_return:",
    "movz x5, #{low}, lsl #32",
    "movk x5, #{high}, lsl #48",
    "mov x8, #139",
    "svc #0",
    ".size dsx_signal_return, . - dsx_signal_return",
    ".popsection",
    low = const MARKED >> 32 & 0xffff,
    high = const MARKED >> 48,
);

// long dsx_copy_own(void *into, u64 from, size_t len)
//
// Copies the process's own memory. 0, or 1 when it cannot be read: `copy_failed` sends the thread to
// the end for that.
global_asm!(
    ".pushsection .text.dsx_copy_own, \"ax\", @progbits",
    ".balign 4",
    ".hidden dsx_copy_own",
    ".hidden dsx_copy_own_at",
    ".hidden dsx_copy_own_failed",
    ".globl dsx_copy_own, dsx_copy_own_at, dsx_copy_own_failed",
    ".type dsx_copy_own, @function",
    "dsx_copy_own:",
    "cbz x2, 3f",
    "2:",
    "dsx_copy_own_at:",
    "ldrb w3, [x1], #1",
    "strb w3, [x0], #1",
    "subs x2, x2, #1",
    "b.ne 2b",
    "3:",
    "mov x0, #0",
    "ret",
    "dsx_copy_own_failed:",
    "mov x0, #1",
    "ret",
    ".size dsx_copy_own, . - dsx_copy_own",
    ".popsection",
);

extern "C" {
    pub(super) fn dsx_signal_return();
    pub(super) fn dsx_copy_own(into: *mut u8, from: u64, len: usize) -> u64;
    fn dsx_copy_own_at();
    fn dsx_copy_own_failed();
}

/// Whether the fault whose handler has `context` is of a read in [`dsx_copy_own`]: it then goes on,
/// without what it could not read. Memory that a debugger watches is such too: the processor says
/// so before it is read, and would again.
pub(super) fn copy_failed(_signal: i32, context: &mut libc::ucontext_t) -> bool {
    let address = |label: unsafe extern "C" fn()| label as *const () as u64;
    if context.uc_mcontext.pc != address(dsx_copy_own_at) {
        return false;
    }
    context.uc_mcontext.pc = address(dsx_copy_own_failed);
    true
}

/// Makes a call that the thread's filter refuses ([`super::enter`]). The thread comes back with the
/// guest's floating point and vector registers.
pub(super) fn refused_call() {
    // SAFETY: the call does not run: its handler takes the thread in, and leaves the registers as
    // they were but for those named here, which are all that a call may change and the lower halves
    // of the vector registers that one keeps.
    unsafe {
        asm!(
            "svc #0",
            in("x8") libc::SYS_getpid,
            out("v8") _,
            out("v9") _,
            out("v10") _,
            out("v11") _,
            out("v12") _,
            out("v13") _,
            out("v14") _,
            out("v15") _,
            clobber_abi("C"),
        );
    }
}

/// What a guest thread keeps of its processor's.
pub(super) struct Kept {
    /// The registers [`super::enter`] had, to go back to when the thread ends: x0 to x30, sp, pc
    /// and pstate.
    home: [u64; 34],
    /// The guest's kernel has the thread run one instruction and stop.
    stepping: bool,
    /// The instruction that is in the thread's slot now, when one is.
    copied: Option<Out>,
}

/// An instruction that runs in the slot, out of its place.
#[derive(Clone, Copy)]
struct Out {
    /// Where the guest's code has it.
    at: u64,
    copied: Copied,
    /// What the register that was lent to it held.
    lent: u64,
}

impl Kept {
    pub(super) const NEW: Self = Self {
        home: [0; 34],
        stepping: false,
        copied: None,
    };
}

/// A thread's slot is in the page after its [`super::State`], which no frame gets to: the stack
/// is far longer.
const SLOT_AT: u64 = (std::mem::size_of::<super::State>() as u64).next_multiple_of(4096);

/// How far before the place it runs at the slot is mapped to be written.
const WRITTEN_BEFORE: u64 = STATE_AT + SLOT_AT;

// The handler's stack is what is left, and has far more than it needs.
const _: () = assert!(SLOT_AT as usize + 4096 + (128 << 10) <= HANDLER_STACK);

/// Whether a thread at `at` runs an instruction of the guest's code in its slot, which is among
/// the host's pages: what it raises is the guest's.
pub(super) fn in_slot(state: &super::State, at: u64) -> bool {
    let slot = std::ptr::from_ref(state) as u64 + SLOT_AT;
    state.kept.copied.is_some() && (slot..slot + 4 * SLOT as u64).contains(&at)
}

/// The instruction at `at`, where the code may read it.
fn instruction(at: u64) -> Option<u32> {
    let mut bytes = [0; 4];
    (at % 4 == 0 && read_own(at, &mut bytes)).then(|| u32::from_le_bytes(bytes))
}

/// Where the thread's code is.
pub(super) fn at(context: &libc::ucontext_t) -> u64 {
    context.uc_mcontext.pc
}

/// Syndromes that say what the host's kernel tells a handler by a signal alone: the class, and
/// that the instruction is 32 bits long.
const LONG: u64 = 1 << 25;
const UNKNOWN: u64 = aarch64::EC_UNKNOWN << 26 | LONG;
const FLOATING_POINT: u64 = 0x2C << 26 | LONG;
/// The bit of a floating point exception's syndrome that says the bits for its kinds hold.
const FLOATING_POINT_KIND: u64 = 1 << 23;
/// The end of a single step: the class, and the debug exception's status.
const STEPPED: u64 = aarch64::EC_STEP << 26 | LONG | 0x22;

/// The classes of the processor's own breakpoints and watchpoints, and the code of the SIGTRAP the
/// host's kernel raises for one.
const BREAKPOINT: u64 = 0x30;
const WATCHPOINT: u64 = 0x34;
const TRAP_HWBKPT: i32 = 4;

/// The records of a signal's frame begin here in `uc_mcontext`, after its registers and at the next
/// 16 bytes, and have this much room in it.
const RESERVED_AT: usize = 288;
const RESERVED_LEN: usize = 4096;
const _: () = assert!(std::mem::size_of::<libc::mcontext_t>() == RESERVED_AT + RESERVED_LEN);

/// The records the trap knows by name, beside those of [`crate::aarch64`]: the syndrome, the one
/// that says more follow the room above, and SME's registers, which no guest has.
const ESR_MAGIC: u32 = 0x4553_5201;
const EXTRA_MAGIC: u32 = 0x4558_5401;
const ZA_MAGIC: u32 = 0x5436_6345;
const ZT_MAGIC: u32 = 0x5A54_4E01;
/// SVE_SIG_FLAG_SM: the registers are those of SME's streaming mode.
const SVE_FLAG_STREAMING: u16 = 1;
/// The sizes of the record that says more follow, and of the one at the end.
const EXTRA_LEN: usize = 32;
const END_LEN: usize = 16;
/// The most that the records take which the trap leaves as they are (FPMR, POR_EL0, the guarded
/// stack, TPIDR2_EL0: 16 to 32 bytes each).
const OTHERS_MOST: usize = 256;

/// Calls `see` with each record in `room`, a frame's room for records or what comes after it: its
/// kind, and its bytes with its head. Returns where more of them are and how long that is, when a
/// record says so.
fn walk<'a>(room: &'a [u8], mut see: impl FnMut(u32, &'a [u8])) -> Option<(u64, usize)> {
    let word = |at: usize| Some(u32::from_le_bytes(room.get(at..at + 4)?.try_into().ok()?));
    let mut at = 0;
    loop {
        let (magic, size) = (word(at)?, word(at + 4)? as usize);
        if magic == 0 || size < 8 {
            return None;
        }
        let record = room.get(at..at + size)?;
        if magic == EXTRA_MAGIC {
            let rest = u64::from_le_bytes(record.get(8..16)?.try_into().ok()?);
            return Some((rest, word(at + 16)? as usize));
        }
        see(magic, record);
        at += size;
    }
}

/// The records of a frame whose room for them is at `reserved`: `fpsimd` (an `fpsimd_context`),
/// `others` as they are, and `sve` as a `sve_context` of registers that long. The host's kernel
/// takes a frame's records from its room in `uc_mcontext`, and when that is too small, the rest
/// right after a record that says so.
///
/// They take no more than [`RESERVED_LEN`] and [`FRAME_GROWTH`] bytes when `others` is no longer
/// than [`OTHERS_MOST`].
fn lay_records(reserved: u64, fpsimd: &[u8], others: &[u8], sve: Option<(u16, &[u8])>) -> Vec<u8> {
    let mut laid = [fpsimd, others].concat();
    if let Some((length, registers)) = sve {
        let size = aarch64::sve_record_len(length);
        if laid.len() + size + END_LEN > RESERVED_LEN {
            let rest = reserved + (laid.len() + EXTRA_LEN + END_LEN) as u64;
            let mut extra = [0; EXTRA_LEN + END_LEN];
            extra[..4].copy_from_slice(&EXTRA_MAGIC.to_le_bytes());
            extra[4..8].copy_from_slice(&(EXTRA_LEN as u32).to_le_bytes());
            extra[8..16].copy_from_slice(&rest.to_le_bytes());
            extra[16..20].copy_from_slice(&((size + END_LEN) as u32).to_le_bytes());
            laid.extend(extra);
        }
        let end = laid.len() + size;
        laid.extend(aarch64::sve_head(length));
        laid.extend(registers);
        laid.resize(end, 0);
    }
    laid.extend([0; END_LEN]);
    laid
}

/// The rooms for the records of the frame of a thread that waits: where the first is, its bytes,
/// and those of the second when there is one.
fn rooms(it: &Waiting) -> Option<(u64, Vec<u8>, Vec<u8>)> {
    let at = (std::mem::offset_of!(libc::ucontext_t, uc_mcontext) + RESERVED_AT) as u64;
    let reserved = it.context().checked_add(at)?;
    let first = it.read(reserved, RESERVED_LEN)?;
    let more = match walk(&first, |_, _| ()) {
        Some((rest, len)) => it.read(rest, len)?,
        None => Vec::new(),
    };
    Some((reserved, first, more))
}

/// Calls `see` with each record of `rooms`, as [`walk`].
fn see_all<'a>(first: &'a [u8], more: &'a [u8], mut see: impl FnMut(u32, &'a [u8])) {
    if walk(first, &mut see).is_some() {
        // There are two rooms at most.
        walk(more, see);
    }
}

/// The extended state of a thread that waits, whose SVE registers are `length` bytes long where the
/// processor has them ([`Waiting::extended`]). The records say themselves what they hold.
///
/// In SME's streaming mode, which the guest's kernel knows nothing of, V0 to V31 stay.
pub(super) fn extended(it: &Waiting, length: Option<u16>) -> Option<(Vec<u8>, u64)> {
    let (_, first, more) = rooms(it)?;
    let (mut fpsimd, mut sve) = (None, None);
    see_all(&first, &more, |magic, record| match magic {
        FPSIMD_MAGIC if record.len() == FPSIMD_RECORD => fpsimd = Some(record),
        // One with no registers is there where the thread has none in use.
        SVE_MAGIC if record.len() > SVE_HEAD => {
            let flags = u16::from_le_bytes([record[10], record[11]]);
            if let (Some(length), 0) = (length, flags & SVE_FLAG_STREAMING) {
                sve = record.get(SVE_HEAD..SVE_HEAD + aarch64::sve_registers_len(length));
            }
        }
        _ => {}
    });
    let mut into = Box::new([0; RECORDS_MOST]);
    let len = aarch64::write_records(fpsimd?, length, sve, &mut into)?;
    Some((into[..len].to_vec(), 0))
}

/// Gives a thread that waits the extended state `state`, as [`extended`]
/// ([`Waiting::set_extended`]). The records of what the guest's kernel does not keep stay as they
/// are.
///
/// The host's kernel leaves the SVE registers out of a frame where the thread has none in use. When
/// `state` has them, their record comes in here all the same: the frame is at the top of the part of
/// the signal stack that frames go in ([`HANDLER_STACK`]), with [`FRAME_GROWTH`] bytes of the
/// thread's own above it. What was between, the record of the caller for whoever unwinds the stack,
/// nothing reads any more. The host's kernel takes the records as the thread goes back to its code,
/// and has nothing of them but the frame.
pub(super) fn set_extended(it: &Waiting, state: &[u8], length: Option<u16>) -> bool {
    let Some(new) = aarch64::split_records(state, length) else {
        return false;
    };
    let Some((reserved, first, more)) = rooms(it) else {
        return false;
    };
    let mut others = Vec::new();
    see_all(&first, &more, |magic, record| {
        if ![FPSIMD_MAGIC, SVE_MAGIC, ESR_MAGIC, ZA_MAGIC, ZT_MAGIC].contains(&magic) {
            others.extend_from_slice(record);
        }
    });
    if others.len() > OTHERS_MOST {
        return false;
    }
    let sve = length.zip(new.sve);
    it.write(reserved, &lay_records(reserved, new.fpsimd, &others, sve))
}

/// How many registers a signal's frame has one after another (x0 to x30, sp, pc and pstate), and where
/// they begin in what a handler is given.
pub(super) const MACHINE: usize = 34;
pub(super) const MACHINE_AT: usize = std::mem::offset_of!(libc::ucontext_t, uc_mcontext)
    + std::mem::offset_of!(libc::mcontext_t, regs);
const _: () = assert!(
    std::mem::offset_of!(libc::mcontext_t, pstate)
        == std::mem::offset_of!(libc::mcontext_t, regs) + 8 * (MACHINE - 1)
);

/// The registers of the guest's code, in [`crate::aarch64::FRAME`]'s order, from those of its signal's
/// frame, its thread pointer and whether it runs one instruction, as PSTATE says that.
pub(super) fn frame(machine: &[u64; MACHINE], pointer: u64, step: u64) -> Frame {
    let mut frame: Frame = [0; crate::channel::FRAME];
    frame[..31].copy_from_slice(&machine[..31]);
    frame[FRAME_SP] = machine[31];
    frame[FRAME_PC] = machine[32];
    frame[FRAME_PSTATE] = machine[33] & !PSTATE_SS | step & PSTATE_SS;
    frame[FRAME_TPIDR] = pointer;
    frame
}

impl Trapped<'_> {
    /// The call that raised SIGSYS, or `None` for one of another processor's kind. The thread
    /// stands after the call from here on.
    ///
    /// # Safety
    ///
    /// `info` is the handler's own.
    pub(super) unsafe fn call(&mut self, info: *const libc::siginfo_t) -> Option<Call> {
        // `siginfo_t`'s `_sigsys`: after the signal's number come the answer of the filter
        // (`si_errno`) and the code, then the address after the call, its number and its
        // processor's kind.
        // SAFETY: the caller's contract; the host's kernel wrote the union for SIGSYS.
        let (answer, next, number, arch) = unsafe {
            let base = info.cast::<u8>();
            (
                base.add(4).cast::<i32>().read(),
                base.add(16).cast::<u64>().read(),
                base.add(24).cast::<i32>().read(),
                base.add(28).cast::<u32>().read(),
            )
        };
        if arch != crate::pass::arch_word(THIS) {
            return None;
        }
        // The host's kernel takes a first argument for a result it may have given, and has the
        // thread stand at the call again for it.
        self.context.uc_mcontext.pc = next;
        let registers = &mut self.context.uc_mcontext.regs;
        registers[0] =
            first_argument::of(answer as u16, registers[0], |at| read_own(at, &mut [0; 1]));
        Some(self.call_before(number as u32 as u64, next))
    }

    fn call_before(&self, number: u64, next: u64) -> Call {
        let registers = &self.context.uc_mcontext.regs;
        Call {
            number,
            arguments: std::array::from_fn(|index| registers[index]),
            next,
        }
    }

    /// The call the thread is about to make, when it stands at one.
    pub(super) fn call_here(&self) -> Option<Call> {
        let at = self.context.uc_mcontext.pc;
        // `svc`, whatever its number: the host's kernel looks at none.
        instruction(at)
            .filter(|instruction| instruction & 0xFFE0_001F == 0xD400_0001)
            .map(|_| self.call_before(self.context.uc_mcontext.regs[8] as u32 as u64, at + 4))
    }

    /// The thread stands after `call`, as when the call returned.
    pub(super) fn go_past(&mut self, call: &Call) {
        self.context.uc_mcontext.pc = call.next;
    }

    /// The call ends with `result`.
    pub(super) fn result_is(&mut self, result: u64) {
        self.context.uc_mcontext.regs[0] = result;
    }

    /// Where the guest's code has its stack.
    pub(super) fn stack(&self) -> u64 {
        self.context.uc_mcontext.sp
    }

    /// What [`frame`] needs beside the registers and the thread pointer: the bit of PSTATE that has
    /// the thread run one instruction, which is in no frame of the host's.
    pub(super) fn more(&self) -> u64 {
        match self.state.kept.stepping {
            true => PSTATE_SS,
            false => 0,
        }
    }

    pub(super) fn set_registers(&mut self, frame: &Frame) {
        let machine = &mut self.context.uc_mcontext;
        machine.regs.copy_from_slice(&frame[..31]);
        machine.sp = frame[FRAME_SP];
        machine.pc = frame[FRAME_PC];
        // The host's kernel takes no frame with another bit of the state set.
        machine.pstate = frame[FRAME_PSTATE] & PSTATE_USER & !PSTATE_SS;
        self.state.guest_pointer = frame[FRAME_TPIDR];
        self.state.kept.stepping = frame[FRAME_PSTATE] & PSTATE_SS != 0;
    }

    /// Keeps the registers of the code that entered the thread.
    pub(super) fn keep_home(&mut self) {
        let machine = &self.context.uc_mcontext;
        let home = &mut self.state.kept.home;
        home[..31].copy_from_slice(&machine.regs);
        home[31..].copy_from_slice(&[machine.sp, machine.pc, machine.pstate]);
    }

    /// Has the thread go on where it was entered, with what [`Trapped::keep_home`] kept.
    pub(super) fn go_home(&mut self) {
        let home = self.state.kept.home;
        let machine = &mut self.context.uc_mcontext;
        machine.regs.copy_from_slice(&home[..31]);
        [machine.sp, machine.pc, machine.pstate] = [home[31], home[32], home[33]];
    }

    /// Where the thread's slot is.
    fn slot(&self) -> u64 {
        std::ptr::from_ref(&*self.state) as u64 + SLOT_AT
    }

    /// Takes the thread out of its slot, when it is there: back to the instruction as the guest's
    /// code has it when that has not run, or past it. In the second case the step is over, and
    /// this is what the guest's kernel hears of it.
    pub(super) fn come_back(&mut self) -> Option<Request> {
        let Out { at, copied, lent } = self.state.kept.copied.take()?;
        let slot = self.slot();
        let machine = &mut self.context.uc_mcontext;
        let done = machine.pc != slot;
        if let Some(lend) = copied.lent {
            machine.regs[lend.register] = lent;
        }
        if !done {
            machine.pc = at;
            return None;
        }
        if copied.links {
            machine.regs[30] = at.wrapping_add(4);
        }
        machine.pc = match (machine.pc.wrapping_sub(slot), copied.taken) {
            (TAKEN, Some(taken)) => taken,
            (PASSED, _) => at.wrapping_add(4),
            _ => machine.pc,
        };
        Some(self.stepped())
    }

    /// The end of a step, with the thread where its next instruction is.
    fn stepped(&mut self) -> Request {
        self.state.kept.stepping = false;
        Request::Exception {
            syndrome: STEPPED,
            address: self.context.uc_mcontext.pc,
        }
    }

    /// Runs one instruction of the guest's code when its kernel asked for that, as far as that is
    /// done without going back to the code: what the kernel hears of it. `None` when the thread
    /// is to go back, to its code or to the slot.
    pub(super) fn go_on(&mut self) -> Option<Request> {
        if !self.state.kept.stepping {
            return None;
        }
        let pc = self.context.uc_mcontext.pc;
        // An instruction that is not there to read is run where it is, and raises its fault.
        let there = instruction(pc)?;
        let slot = self.slot();
        match step(there, pc, &self.context.uc_mcontext.regs, slot) {
            Step::InPlace => None,
            Step::Call => {
                let call = self.call_here()?;
                self.go_past(&call);
                // A call that reaches the guest's kernel is the step for it, which it ends.
                self.state.kept.stepping = false;
                Some(self.judge(call).unwrap_or_else(|| self.stepped()))
            }
            Step::Done { next, write } => {
                let machine = &mut self.context.uc_mcontext;
                if let Some(write) = write {
                    machine.regs[write.register] = write.value;
                }
                machine.pc = next;
                Some(self.stepped())
            }
            Step::Copy(copied) => {
                fill_slot(slot, copied.slot());
                let machine = &mut self.context.uc_mcontext;
                let mut out = Out {
                    at: pc,
                    copied,
                    lent: 0,
                };
                if let Some(lend) = copied.lent {
                    out.lent = std::mem::replace(&mut machine.regs[lend.register], lend.value);
                }
                machine.pc = slot;
                self.state.kept.copied = Some(out);
                None
            }
        }
    }

    /// What the guest's kernel hears of the exception that raised `signal`.
    ///
    /// # Safety
    ///
    /// `info` is the handler's own.
    pub(super) unsafe fn fault(&mut self, signal: i32, info: *const libc::siginfo_t) -> Request {
        // SAFETY: the caller's contract; every siginfo of a fault has its address.
        let (code, address) = unsafe { ((*info).si_code, (*info).si_addr() as u64) };
        let mut syndrome = None;
        let mut see = |magic, record: &[u8]| {
            if let (ESR_MAGIC, Some(bytes)) = (magic, record.get(8..16)) {
                syndrome = bytes.try_into().ok().map(u64::from_le_bytes);
            }
        };
        // SAFETY: the handler's own frame, which nothing changes meanwhile: the room is within
        // `uc_mcontext`, by the assertion at RESERVED_AT, and a record of the host's kernel says where
        // more are.
        unsafe {
            let context = std::ptr::from_ref(&self.context.uc_mcontext).cast::<u8>();
            let first = std::slice::from_raw_parts(context.add(RESERVED_AT), RESERVED_LEN);
            if let Some((rest, len)) = walk(first, &mut see) {
                walk(std::slice::from_raw_parts(rest as *const u8, len), see);
            }
        }
        let pc = self.context.uc_mcontext.pc;
        exception(signal, code, address, syndrome, pc, instruction)
    }
}

/// What the guest's kernel hears of the exception that raised `signal` with `code` and `address`
/// at the code's `pc`: a touch of memory, or the exception as its processor would tell it.
/// `syndrome` is the frame's, which the host's kernel leaves from an earlier fault for the
/// signals it does not write one for; `read` reads an instruction.
fn exception(
    signal: i32,
    code: i32,
    address: u64,
    syndrome: Option<u64>,
    pc: u64,
    read: impl Fn(u64) -> Option<u32>,
) -> Request {
    /// The top byte of an address is a program's own.
    const ADDRESS: u64 = (1 << 56) - 1;
    /// `FPE_FLTINV`, `FPE_FLTDIV`, `FPE_FLTOVF`, `FPE_FLTUND` and `FPE_FLTRES`, and the bits of the
    /// syndrome that say the same.
    const FPE_KINDS: [(i32, u64); 5] = [
        (7, 1 << 0),
        (3, 1 << 1),
        (4, 1 << 2),
        (5, 1 << 3),
        (6, 1 << 4),
    ];
    let (syndrome, address) = match (signal, syndrome) {
        (libc::SIGSEGV | libc::SIGBUS, Some(syndrome)) => {
            if let Some(abort) =
                abort(syndrome).filter(|_| code != libc::BUS_ADRALN || signal == libc::SIGSEGV)
            {
                if abort.translation || abort.permission {
                    return Request::Memory {
                        address: address & ADDRESS,
                        write: abort.write,
                        execute: abort.execute,
                    };
                }
            }
            (syndrome, address & ADDRESS)
        }
        (libc::SIGFPE, _) => {
            let kind = FPE_KINDS.iter().find(|(kind, _)| *kind == code);
            let kind = kind.map_or(0, |(_, bit)| FLOATING_POINT_KIND | bit);
            (FLOATING_POINT | kind, pc)
        }
        // The address is the breakpoint's, or what was touched for a watchpoint.
        (libc::SIGTRAP, _) if code == TRAP_HWBKPT => {
            let class = if address == pc {
                BREAKPOINT
            } else {
                WATCHPOINT
            };
            (class << 26 | LONG | 0x22, address & ADDRESS)
        }
        (libc::SIGTRAP, _) => match read(pc) {
            Some(brk) if brk & 0xFFE0_001F == 0xD420_0000 => {
                let number = u64::from(brk >> 5 & 0xFFFF);
                (aarch64::EC_BRK << 26 | LONG | number, pc)
            }
            _ => (UNKNOWN, pc),
        },
        _ => (UNKNOWN, pc),
    };
    Request::Exception { syndrome, address }
}

/// Puts `instructions` into the slot at `slot` of the calling thread's own pages, ready to run.
fn fill_slot(slot: u64, instructions: [u32; SLOT]) {
    let written = slot - WRITTEN_BEFORE;
    // SAFETY: the page at `written` is the thread's own, may be written and shows the slot's
    // ([`CODE_AT`]). The slot starts at a line of the caches, which is at least 16 bytes long, so one
    // line holds it: it is written back to where instructions are read from, and what was read from
    // there before is dropped, by the address it runs at.
    unsafe {
        (written as *mut [u32; SLOT]).write_volatile(instructions);
        asm!(
            "dc cvau, {written}",
            "dsb ish",
            "ic ivau, {slot}",
            "dsb ish",
            "isb",
            written = in(reg) written,
            slot = in(reg) slot,
            options(nostack, preserves_flags),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::ops::Range;

    /// Where a frame is, and its thread's pages around it.
    const PAGES: Range<u64> = 0x10000..0x20000;
    const CONTEXT: u64 = 0x14000;

    fn with_memory<T>(memory: &RefCell<Vec<u8>>, ask: impl FnOnce(&Waiting) -> T) -> T {
        let place = |at: u64, len: usize| {
            let at = (at - PAGES.start) as usize;
            at..at + len
        };
        ask(&Waiting {
            stands: [CONTEXT, 0, 0],
            pages: PAGES,
            read: &|at, into| {
                into.copy_from_slice(&memory.borrow()[place(at, into.len())]);
                true
            },
            write: &|at, bytes| {
                memory.borrow_mut()[place(at, bytes.len())].copy_from_slice(bytes);
                true
            },
        })
    }

    #[test]
    fn nfr5_a_frame_with_no_sve_registers_takes_them_however_long_they_are() {
        let mut fpsimd = [7; FPSIMD_RECORD];
        fpsimd[..4].copy_from_slice(&FPSIMD_MAGIC.to_le_bytes());
        fpsimd[4..8].copy_from_slice(&(FPSIMD_RECORD as u32).to_le_bytes());
        // FPMR's record, which the trap leaves as it is.
        let mut other = [0; 16];
        other[..4].copy_from_slice(&0x4650_4D52_u32.to_le_bytes());
        other[4..8].copy_from_slice(&16_u32.to_le_bytes());
        for length in [None, Some(16), Some(64), Some(128), Some(SVE_LENGTH_MOST)] {
            // A frame as the host's kernel makes it for a thread that uses no SVE.
            let memory = RefCell::new(vec![0xFF; (PAGES.end - PAGES.start) as usize]);
            let at = (std::mem::offset_of!(libc::ucontext_t, uc_mcontext) + RESERVED_AT) as u64;
            let reserved = CONTEXT + at;
            let first = lay_records(reserved, &fpsimd, &other, None);
            with_memory(&memory, |it| assert!(it.write(reserved, &first)));
            let (mut state, _) = with_memory(&memory, |it| extended(it, length)).unwrap();
            let split = aarch64::split_records(&state, length).unwrap();
            assert_eq!(split.fpsimd, fpsimd);
            assert_eq!(split.sve.is_some(), length.is_some());
            // Another value in each byte of the registers.
            state[16..FPSIMD_RECORD].fill(9);
            let registers = length.map_or(0, aarch64::sve_registers_len);
            for (at, byte) in state.iter_mut().skip(FPSIMD_RECORD + SVE_HEAD).enumerate() {
                *byte = if at < registers { at as u8 } else { 0 };
            }
            assert!(with_memory(&memory, |it| set_extended(it, &state, length)));
            let back = with_memory(&memory, |it| extended(it, length)).unwrap();
            assert_eq!(back, (state, 0));
            // The record that is not of the vectors is still there, and a second change finds all.
            let (_, first, more) = with_memory(&memory, rooms).unwrap();
            let mut seen = Vec::new();
            see_all(&first, &more, |magic, record| {
                seen.push((magic, record.to_vec()))
            });
            assert_eq!(seen[1], (0x4650_4D52, other.to_vec()));
            assert_eq!(seen.len(), if length.is_some() { 3 } else { 2 });
        }
    }

    #[test]
    fn nfr5_records_that_lead_out_of_the_threads_pages_are_not_followed() {
        let memory = RefCell::new(vec![0; (PAGES.end - PAGES.start) as usize]);
        let at = (std::mem::offset_of!(libc::ucontext_t, uc_mcontext) + RESERVED_AT) as u64;
        for (rest, len) in [(0x20000 - 16, 32_u32), (0, 16), (u64::MAX, 16)] {
            let mut extra = [0; EXTRA_LEN];
            extra[..4].copy_from_slice(&EXTRA_MAGIC.to_le_bytes());
            extra[4..8].copy_from_slice(&(EXTRA_LEN as u32).to_le_bytes());
            extra[8..16].copy_from_slice(&rest.to_le_bytes());
            extra[16..20].copy_from_slice(&len.to_le_bytes());
            with_memory(&memory, |it| {
                assert!(it.write(CONTEXT + at, &extra));
                assert_eq!(extended(it, None), None);
            });
        }
    }

    #[test]
    fn fr49_a_fault_reaches_the_kernel_as_its_processor_would_tell_it() {
        let brk = |_| Some(0xD420_00A0);
        let tell = |signal, code, syndrome| {
            exception(signal, code, 0xB400_0000_1234_5678, syndrome, 0x4000, brk)
        };
        // A write to a page that is not there, and running one that may not be run.
        assert_eq!(
            tell(libc::SIGSEGV, 1, Some(0x9200_0047)),
            Request::Memory {
                address: 0x1234_5678,
                write: true,
                execute: false
            }
        );
        assert_eq!(
            tell(libc::SIGSEGV, 2, Some(0x8200_000F)),
            Request::Memory {
                address: 0x1234_5678,
                write: false,
                execute: true
            }
        );
        // An access that is not aligned stays the exception it is.
        assert_eq!(
            tell(libc::SIGBUS, libc::BUS_ADRALN, Some(0x9200_0021)),
            Request::Exception {
                syndrome: 0x9200_0021,
                address: 0x1234_5678
            }
        );
        // The rest has the syndrome of an earlier fault in its frame, which is not looked at.
        for (signal, code, syndrome) in [
            (libc::SIGTRAP, 1, 0xF200_0005),
            (libc::SIGILL, 1, 0x0200_0000),
            (libc::SIGFPE, 3, 0xB280_0002),
        ] {
            assert_eq!(
                tell(signal, code, Some(0x9200_0047)),
                Request::Exception {
                    syndrome,
                    address: 0x4000
                }
            );
        }
    }
}
