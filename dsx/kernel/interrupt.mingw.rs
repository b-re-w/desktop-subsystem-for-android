//! Interrupts on Windows: the processor's thread is suspended, its registers are read and, if
//! it is to take the interrupt, changed, and it is resumed.
//!
//! The thread is suspended only for that. Nothing between the suspension and the resumption
//! takes a lock or allocates, so a thread suspended while it held one is never waited for.

use std::io;
use std::mem;

use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{GetThreadContext, SetThreadContext, CONTEXT};
#[cfg(target_arch = "x86_64")]
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT_CONTROL_AMD64, CONTEXT_INTEGER_AMD64,
};
#[cfg(target_arch = "aarch64")]
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT_CONTROL_ARM64, CONTEXT_INTEGER_ARM64,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, ResumeThread, SuspendThread,
    THREAD_GET_CONTEXT, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
};

use super::{bring, Frame};

/// Nothing is installed for the whole process on Windows.
pub(super) struct Installed;

impl Installed {
    pub(super) fn new() -> io::Result<Installed> {
        Ok(Installed)
    }
}

/// A processor's thread, which another thread suspends.
pub(super) struct Thread {
    handle: HANDLE,
    id: u32,
}

// SAFETY: the handle is the process's own for the thread, valid until the value is dropped,
// and any thread may use it.
unsafe impl Send for Thread {}

impl Thread {
    /// The calling thread.
    pub(super) fn current() -> Option<Thread> {
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo handles of this process and thread are duplicated into a real
        // handle for the thread, with only what suspending it and its registers need.
        let made = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentThread(),
                GetCurrentProcess(),
                &mut handle,
                THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT,
                0,
                0,
            )
        };
        // SAFETY: no argument.
        let id = unsafe { GetCurrentThreadId() };
        (made != 0).then_some(Thread { handle, id })
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        // SAFETY: the handle DuplicateHandle made, closed once.
        unsafe { CloseHandle(self.handle) };
    }
}

/// The registers have to be 16 bytes aligned for the system to read and write them.
#[repr(C, align(16))]
struct Context(CONTEXT);

/// Suspends `thread`, brings it to its interrupts if it runs the kernel's code, and resumes it.
pub(super) fn reach(thread: &Thread) {
    // SAFETY: no argument.
    if thread.id == unsafe { GetCurrentThreadId() } {
        // Its own interrupt: it is in the host, and looks at its word on the way back.
        return;
    }
    // SAFETY: the handle has the right to suspend the thread.
    if unsafe { SuspendThread(thread.handle) } == u32::MAX {
        return;
    }
    // SAFETY: zeros are a valid CONTEXT; the flags say which registers are wanted.
    let mut context: Context = Context(unsafe { mem::zeroed() });
    context.0.ContextFlags = WANTED;
    // SAFETY: the thread is suspended, so this waits until it has stopped and reads what it
    // has; the context is aligned as the call needs.
    if unsafe { GetThreadContext(thread.handle, &mut context.0) } != 0 {
        if let Some((at, sp)) = bring(&frame(&context.0)) {
            go_on(&mut context.0, at, sp);
            // SAFETY: the same registers that were read, two of them changed, for a thread
            // that is still suspended.
            unsafe { SetThreadContext(thread.handle, &context.0) };
        }
    }
    // SAFETY: the suspension above is undone.
    unsafe { ResumeThread(thread.handle) };
}

/// The registers [`reach`] reads and writes: the control and the integer ones.
#[cfg(target_arch = "x86_64")]
const WANTED: u32 = CONTEXT_CONTROL_AMD64 | CONTEXT_INTEGER_AMD64;
#[cfg(target_arch = "aarch64")]
const WANTED: u32 = CONTEXT_CONTROL_ARM64 | CONTEXT_INTEGER_ARM64;

/// The registers of a stopped thread, in the order of the kernel's `struct pt_regs`.
#[cfg(target_arch = "x86_64")]
pub(crate) fn frame(c: &CONTEXT) -> Frame {
    [
        c.R15,
        c.R14,
        c.R13,
        c.R12,
        c.Rbp,
        c.Rbx,
        c.R11,
        c.R10,
        c.R9,
        c.R8,
        c.Rax,
        c.Rcx,
        c.Rdx,
        c.Rsi,
        c.Rdi,
        u64::MAX,
        c.Rip,
        u64::from(c.SegCs),
        u64::from(c.EFlags),
        c.Rsp,
        u64::from(c.SegSs),
    ]
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn frame(c: &CONTEXT) -> Frame {
    let mut frame = [0; super::FRAME];
    // SAFETY: both views of the union are the 31 general registers, as words.
    frame[..31].copy_from_slice(unsafe { &c.Anonymous.X });
    frame[super::SP] = c.Sp;
    frame[super::PC] = c.Pc;
    frame[super::PSTATE] = u64::from(c.Cpsr);
    frame
}

/// Has the stopped thread go on at `at` with its stack pointer at `sp`.
fn go_on(c: &mut CONTEXT, at: u64, sp: u64) {
    #[cfg(target_arch = "x86_64")]
    {
        c.Rip = at;
        c.Rsp = sp;
    }
    #[cfg(target_arch = "aarch64")]
    {
        c.Pc = at;
        c.Sp = sp;
    }
}
