//! What the trap has of an x86-64 processor: `syscall`, FS and GS, the registers and the XSAVE area
//! of a signal's frame, and the processor's exceptions as the host's kernel tells a handler.

use super::{Result, Trapped};
use crate::channel::{Call, Frame, Request};
use crate::pass::Processor;
use std::arch::asm;
use std::io::Error;

/// The processor whose calls the trap takes.
pub(super) const THIS: Processor = Processor::X86_64;

/// How many bytes of a guest thread's signal stack the host's kernel may put a frame in: all.
pub(super) const HANDLER_STACK: usize = super::SIGNAL_STACK;

/// What the trap has to know of the processor, found once.
pub(super) struct Host {
    /// The processor writes and reads FS's base itself: no call to the host's kernel is needed.
    fsgsbase: bool,
}

/// The bit of AT_HWCAP2 that says the processor's FS and GS bases may be read and written by
/// user code (`HWCAP2_FSGSBASE`).
const HWCAP2_FSGSBASE: u64 = 1 << 1;

impl Host {
    pub(super) fn new() -> Self {
        // SAFETY: plain values; the call only reads the host's auxiliary vector.
        let fsgsbase = unsafe { libc::getauxval(libc::AT_HWCAP2) } & HWCAP2_FSGSBASE != 0;
        Self { fsgsbase }
    }

    /// The thread's own data as the running code has it: FS's base.
    pub(super) fn thread_pointer(&self) -> u64 {
        fs_base(self.fsgsbase)
    }

    /// # Safety
    ///
    /// Nothing of the host's code that runs after this, up to the next change, uses the thread's
    /// own data unless `base` is the host's.
    pub(super) unsafe fn set_thread_pointer(&self, base: u64) {
        // SAFETY: the caller's contract.
        unsafe { set_fs_base(self.fsgsbase, base) }
    }
}

/// Has the host's kernel call `handler` for `signal`, and with `restart` make a call the signal
/// broke off again.
pub(super) fn handle(
    signal: i32,
    handler: extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void),
    restart: bool,
) -> Result<()> {
    // SAFETY: a zeroed sigaction is a valid one; the fields set below are plain values.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler as usize;
    // On the thread's own signal stack, with every signal held off while it runs but those of a
    // fault: one in the handler would end the process without a word. A call the kick broke off is
    // restarted by the host where Linux restarts calls: the handler then hands it to the guest's
    // kernel as it stands.
    action.sa_flags =
        libc::SA_SIGINFO | libc::SA_ONSTACK | if restart { libc::SA_RESTART } else { 0 };
    // SAFETY: `action.sa_mask` is this function's own.
    unsafe { libc::sigfillset(&mut action.sa_mask) };
    for fault in super::FAULTS {
        // SAFETY: as above.
        unsafe { libc::sigdelset(&mut action.sa_mask, fault) };
    }
    // SAFETY: `action` is a whole sigaction; no old one is asked for.
    if unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// The most of [`super::enter`]'s extended state the thread keeps to go back to: more than any
/// XSAVE area a processor has today (AMX's tiles make one about 11 KiB). A longer area has its
/// first part put back, which is the state the host's own code may rely on.
const HOME_EXTENDED: usize = 16 << 10;

/// The registers [`super::enter`] had, to go back to when the thread ends, and its extended
/// state: the first `home_len` bytes of `home_extended`.
pub(super) struct Kept {
    home: [libc::greg_t; 23],
    home_extended: [u8; HOME_EXTENDED],
    home_len: usize,
}

impl Kept {
    pub(super) const NEW: Self = Self {
        home: [0; 23],
        home_extended: [0; HOME_EXTENDED],
        home_len: 0,
    };
}

/// The processor steps the guest's code where it is: no thread runs any in the host's pages.
pub(super) fn in_slot(_state: &super::State, _at: u64) -> bool {
    false
}

/// A system call made by this code, which the filter lets through: what the host's kernel returns,
/// an error's number negated. It touches nothing of the C library, which keeps its error in the
/// thread's own data.
///
/// # Safety
///
/// The call is one the caller answers for.
#[inline(always)]
pub(super) unsafe fn raw(number: u64, arguments: [u64; 6]) -> u64 {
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

fn fs_base(fsgsbase: bool) -> u64 {
    if fsgsbase {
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
unsafe fn set_fs_base(fsgsbase: bool, base: u64) {
    if fsgsbase {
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

/// Where the thread's code is.
pub(super) fn at(context: &libc::ucontext_t) -> u64 {
    context.uc_mcontext.gregs[libc::REG_RIP as usize] as u64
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

/// What the guest's kernel hears of a call of another processor's kind.
pub(super) const OTHER_KIND: Request = Request::Fault {
    vector: GENERAL_PROTECTION,
};

/// The registers of a frame ([`crate::x86_64::FRAME`]), up to its bases.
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

/// Where in FXSAVE's area the host's kernel writes what software reads of the frame
/// (`struct _fpx_sw_bytes`), and the magic word that says the XSAVE area follows.
const SW_BYTES: usize = 464;
const SW_BYTES_END: usize = 512;
const FXSAVE_LEN: usize = 512;
const FP_XSTATE_MAGIC1: u32 = 0x4650_5853;

/// The offset of FS's and GS's bases in a frame ([`crate::x86_64::FRAME`]).
const FRAME_FS: usize = crate::x86_64::FRAME_FS_BASE;
const FRAME_GS: usize = crate::x86_64::FRAME_GS_BASE;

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

    /// The call that raised SIGSYS, or `None` for one of another processor's kind.
    ///
    /// # Safety
    ///
    /// `info` is the handler's own.
    pub(super) unsafe fn call(&mut self, info: *const libc::siginfo_t) -> Option<Call> {
        // SAFETY: the caller's contract.
        let (number, arch) = unsafe { sigsys(info) };
        (arch == crate::pass::arch_word(THIS)).then(|| Call {
            number,
            arguments: self.arguments(),
            next: self.reg(libc::REG_RIP),
        })
    }

    /// The call the thread is about to make, when it stands at one.
    pub(super) fn call_here(&self) -> Option<Call> {
        let at = self.reg(libc::REG_RIP);
        // The thread may not have run its first instruction at `at`, whose page is then not there:
        // a touch of it here would end the process, with every signal held off.
        let mut instruction = [0; 2];
        let there = super::read_own(at, &mut instruction);
        (there && instruction == crate::x86_64::SYSCALL_INSTRUCTION).then(|| Call {
            number: self.reg(libc::REG_RAX),
            arguments: self.arguments(),
            next: at + 2,
        })
    }

    /// The thread stands after `call`, as when the call returned.
    pub(super) fn go_past(&mut self, call: &Call) {
        self.set_reg(libc::REG_RIP, call.next);
    }

    /// The call ends with `result`.
    pub(super) fn result_is(&mut self, result: u64) {
        self.set_reg(libc::REG_RAX, result);
    }

    /// The registers of the guest's code, in [`crate::x86_64::FRAME`]'s order.
    pub(super) fn registers(&self) -> Frame {
        let mut frame: Frame = [0; crate::channel::FRAME];
        for (index, which) in R.iter().enumerate() {
            frame[index] = self.reg(*which);
        }
        frame[FRAME_FS] = self.state.guest_pointer;
        frame[FRAME_GS] = gs_base();
        frame
    }

    pub(super) fn set_registers(&mut self, frame: &Frame) {
        for (index, which) in R.iter().enumerate() {
            self.set_reg(*which, frame[index]);
        }
        self.state.guest_pointer = frame[FRAME_FS];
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

    /// Writes the extended state into the kernel's memory ([`super::Thread::extended`]).
    pub(super) fn give_extended(&mut self, at: u64, len: u64) -> (u64, u64) {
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

    /// Takes the extended state from the kernel's memory ([`super::Thread::set_extended`]).
    pub(super) fn take_extended(&mut self, at: u64, len: u64) -> bool {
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

    /// Keeps the registers and the extended state of the code that entered the thread.
    pub(super) fn keep_home(&mut self) {
        self.state.kept.home = self.context.uc_mcontext.gregs;
        let mut home = [0u8; HOME_EXTENDED];
        let mut home_len = 0;
        if let Some((area, _)) = self.extended_area() {
            home_len = area.len().min(HOME_EXTENDED);
            home[..home_len].copy_from_slice(&area[..home_len]);
        }
        self.state.kept.home_extended = home;
        self.state.kept.home_len = home_len;
    }

    /// Has the thread go on where it was entered, with what [`Trapped::keep_home`] kept.
    pub(super) fn go_home(&mut self) {
        self.context.uc_mcontext.gregs = self.state.kept.home;
        let home = self.state.kept.home_extended;
        let home_len = self.state.kept.home_len;
        if let Some((area, _)) = self.extended_area() {
            let len = area.len().min(home_len);
            area[..len].copy_from_slice(&home[..len]);
        }
    }

    /// The processor steps one instruction itself, by the flag in RFLAGS that the kernel sets: the
    /// thread is never anywhere else for it.
    pub(super) fn come_back(&mut self) -> Option<Request> {
        None
    }

    /// Nothing is left to do before the guest's code runs on.
    pub(super) fn go_on(&mut self) -> Option<Request> {
        None
    }

    /// What the guest's kernel hears of the exception that raised `signal`.
    ///
    /// # Safety
    ///
    /// `info` is the handler's own.
    pub(super) unsafe fn fault(&self, _signal: i32, info: *const libc::siginfo_t) -> Request {
        let gregs = &self.context.uc_mcontext.gregs;
        let vector = gregs[libc::REG_TRAPNO as usize] as u64;
        let error = gregs[libc::REG_ERR as usize] as u64;
        match vector {
            PAGE_FAULT => Request::Memory {
                address: gregs[libc::REG_CR2 as usize] as u64,
                write: error & FAULT_WRITE != 0,
                execute: error & FAULT_FETCH != 0,
            },
            // The signal says whether it was a step or a breakpoint, and not which one: the
            // kernel's process, which gave the thread its breakpoints, asks the host.
            // SAFETY: the caller's contract; every siginfo has its code.
            DEBUG if unsafe { (*info).si_code } == TRAP_HWBKPT => Request::Debug { status: 0 },
            DEBUG => Request::Debug {
                status: DR6_SINGLE_STEP,
            },
            vector => Request::Fault {
                vector: u8::try_from(vector).unwrap_or(u8::MAX),
            },
        }
    }
}

/// The processor's exception numbers that a fault's frame names (`REG_TRAPNO`), which the
/// guest's kernel takes as its own processor's.
const PAGE_FAULT: u64 = 14;
const DEBUG: u64 = 1;
/// The bit of a page fault's error code for a write, and the one for fetching an instruction.
const FAULT_WRITE: u64 = 1 << 1;
const FAULT_FETCH: u64 = 1 << 4;
/// The code of a SIGTRAP for a breakpoint of the processor's debug registers.
const TRAP_HWBKPT: i32 = 4;
/// DR6's bit for one instruction run (`BS`).
const DR6_SINGLE_STEP: u64 = 1 << 14;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_the_frame_holds_the_registers_in_the_order_of_a_frame() {
        assert_eq!(R.len() + 2, crate::x86_64::FRAME.len());
        assert_eq!(R[crate::x86_64::FRAME_RIP], libc::REG_RIP);
        assert_eq!(R[crate::x86_64::FRAME_RFLAGS], libc::REG_EFL);
    }
}
