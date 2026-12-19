//! Faults on Windows: a vectored exception handler, which sees an exception before any
//! frame of the thread's stack is asked, so it does not matter that the kernel's frames
//! have no unwind tables.

use std::ffi::c_void;
use std::io;

use windows_sys::Win32::Foundation::{
    EXCEPTION_ACCESS_VIOLATION, EXCEPTION_ILLEGAL_INSTRUCTION, EXCEPTION_INT_DIVIDE_BY_ZERO,
    EXCEPTION_INT_OVERFLOW, EXCEPTION_IN_PAGE_ERROR, EXCEPTION_PRIV_INSTRUCTION,
    EXCEPTION_STACK_OVERFLOW,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, RemoveVectoredExceptionHandler, CONTEXT, EXCEPTION_POINTERS,
};

use super::{going_on, kernel_code, note, FaultKind};

const CONTINUE_EXECUTION: i32 = -1;
const CONTINUE_SEARCH: i32 = 0;

pub struct Installed {
    handler: *mut c_void,
}

impl Installed {
    pub fn new() -> io::Result<Installed> {
        // SAFETY: `taken` is a handler for the life of the process's code, and it is removed
        // when this is dropped.
        let handler = unsafe { AddVectoredExceptionHandler(1, Some(taken)) };
        if handler.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Installed { handler })
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        // SAFETY: `handler` is what AddVectoredExceptionHandler returned.
        unsafe {
            RemoveVectoredExceptionHandler(self.handler);
        }
    }
}

unsafe extern "system" fn taken(exception: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes a record and a context that live until this returns.
    let (record, context) = unsafe {
        (
            &*(*exception).ExceptionRecord,
            &mut *(*exception).ContextRecord,
        )
    };
    // A thread stopped for an interrupt while the system still handled the fault of one of its
    // instructions: the fault is that instruction's, with the registers it had.
    if let Some(frame) = crate::interrupt::before_entry(context.Rip, context.Rsp) {
        use crate::interrupt::*;
        context.R15 = frame[R15];
        context.R14 = frame[R14];
        context.R13 = frame[R13];
        context.R12 = frame[R12];
        context.Rbp = frame[BP];
        context.Rbx = frame[BX];
        context.R11 = frame[R11];
        context.R10 = frame[R10];
        context.R9 = frame[R9];
        context.R8 = frame[R8];
        context.Rax = frame[AX];
        context.Rcx = frame[CX];
        context.Rdx = frame[DX];
        context.Rsi = frame[SI];
        context.Rdi = frame[DI];
        context.Rip = frame[IP];
        context.EFlags = frame[FLAGS] as u32;
        context.Rsp = frame[SP];
    }
    let touched = || (record.NumberParameters >= 2).then(|| record.ExceptionInformation[1] as u64);
    // Whether what is below the thread's stack is as it was.
    let here = std::ptr::from_ref(&touched) as u64;
    let whole = !crate::start::passed_the_stack(context.Rsp, here);
    // The processor says whether it was a read (0), a write (1) or code (8).
    if record.ExceptionCode == EXCEPTION_ACCESS_VIOLATION
        && record.NumberParameters >= 2
        && record.ExceptionInformation[0] <= 1
        && crate::start::touched(record.ExceptionInformation[1] as u64, context.Rsp)
    {
        if whole {
            // The instruction is done again. One of the kernel's gets there as from any call
            // into the host, looking at its interrupts on the way.
            if kernel_code(context.Rip) {
                (context.Rip, context.Rsp) = going_on(context.Rip, context.Rsp);
            }
            return CONTINUE_EXECUTION;
        }
        return leave(
            note(context.Rip, FaultKind::Stack, touched(), whole),
            context,
        );
    }
    let (kind, address) = match record.ExceptionCode {
        EXCEPTION_ACCESS_VIOLATION | EXCEPTION_IN_PAGE_ERROR => (FaultKind::Access, touched()),
        EXCEPTION_STACK_OVERFLOW => (FaultKind::Access, None),
        EXCEPTION_ILLEGAL_INSTRUCTION | EXCEPTION_PRIV_INSTRUCTION => {
            (FaultKind::Instruction, None)
        }
        EXCEPTION_INT_DIVIDE_BY_ZERO | EXCEPTION_INT_OVERFLOW => (FaultKind::Arithmetic, None),
        // Not a fault of running code: a breakpoint, a debugger's message, a language's own
        // exception.
        _ => return CONTINUE_SEARCH,
    };
    leave(note(context.Rip, kind, address, whole), context)
}

/// Has the thread go on at `to`, if the fault was the kernel's.
fn leave(to: Option<u64>, context: &mut CONTEXT) -> i32 {
    match to {
        Some(to) => {
            // The way out of the kernel returns to where this thread entered it: its second
            // argument. Code that goes on in the kernel has nothing in rsi.
            context.Rsi = crate::start::entered_from();
            (context.Rip, context.Rsp) = going_on(to, context.Rsp);
            CONTINUE_EXECUTION
        }
        None => CONTINUE_SEARCH,
    }
}
