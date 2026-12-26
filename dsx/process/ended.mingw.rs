//! A process that an exception ended has the exception as its code, whose two highest bits say it
//! is an error of the system's.
//!
//! Windows asks its error reporting service about each end of a program that is watched
//! (`ending.mingw.rs`), a program's own end too, and has it wait for the answer: some 37 ms. It does not
//! for `NtTerminateProcess`, so what ends itself with nothing left to finish ends by that.

use std::io::{Error, Result, Write};
use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, HANDLE};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

#[link(name = "ntdll")]
extern "system" {
    fn NtTerminateProcess(process: HANDLE, code: i32) -> i32;
}

pub(super) fn end(code: u32) -> ! {
    // The same 32 bits: Windows keeps them all.
    std::process::exit(code as i32)
}

pub(super) fn now(code: i32) -> ! {
    // What the standard library does at the end of a program, and all that there is to do.
    let _ = std::io::stdout().flush();
    // SAFETY: the handle stands for this process, which ends with the call.
    unsafe { NtTerminateProcess(GetCurrentProcess(), code) };
    // Windows refused, for which there is no reason known.
    std::process::exit(code)
}

/// Ends another process at once. Nobody is told before: it has nothing of the kernel's work left, or
/// nothing that it could still do.
///
/// # Safety
///
/// `process` is an open handle.
pub(crate) unsafe fn end_other(process: HANDLE, code: u32) -> Result<()> {
    // SAFETY: the caller's word.
    match unsafe { NtTerminateProcess(process, code as i32) } {
        0.. => Ok(()),
        status => {
            // SAFETY: a plain call.
            let error = unsafe { RtlNtStatusToDosError(status) };
            Err(Error::from_raw_os_error(error as i32))
        }
    }
}

pub(super) fn by_the_host(code: u32) -> Option<String> {
    (code >> 30 == 3).then(|| format!("exception {code:#x}"))
}

#[cfg(test)]
mod tests {
    use super::super::by_the_host;

    #[test]
    fn nfr5_a_process_that_an_exception_ended_is_told_from_one_that_ended_itself() {
        let faulted = by_the_host(0xC000_0005);
        assert_eq!(faulted.as_deref(), Some("exception 0xc0000005"));
        for code in [0, 1, 2, 3, 101, 125] {
            assert_eq!(by_the_host(code), None, "code {code}");
        }
    }
}
