//! Priorities on Windows: a process's class, whether it runs in the efficiency mode Task Manager
//! shows (EcoQoS), and how soon its memory is taken back.
//!
//! A processor that every other program wants never comes to a thread of a low class, and the kernel
//! waits for a guest process now and then: to apply a change of its address space, or to come out
//! of its code. The threads that do that run ahead of their process's class for as long as it takes
//! ([`Ahead`]).

use super::Level;
use std::io::{Error, Result};
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetPriorityClass, ProcessMemoryPriority,
    ProcessPowerThrottling, SetPriorityClass, SetProcessInformation, SetThreadPriority,
    WaitForSingleObject, ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS,
    IDLE_PRIORITY_CLASS, MEMORY_PRIORITY, MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_NORMAL,
    MEMORY_PRIORITY_VERY_LOW, NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_TIME_CRITICAL,
};

fn check(done: i32) -> Result<()> {
    match done {
        0 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Gives the process of `handle` what `level` stands for.
pub(crate) fn give(process: BorrowedHandle<'_>, level: Level) -> Result<()> {
    set(process.as_raw_handle() as HANDLE, level)
}

/// [`give`] for the process that calls it.
pub(crate) fn own(level: Level) -> Result<()> {
    // SAFETY: a plain call with no arguments.
    set(unsafe { GetCurrentProcess() }, level)
}

fn set(process: HANDLE, level: Level) -> Result<()> {
    const SPEED: u32 = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    // What this program says of the speed, and whether it is the slow one. With nothing said the
    // host decides, as it does for any program.
    let (class, said, slow, memory): (_, _, _, MEMORY_PRIORITY) = match level {
        Level::Raised => (
            ABOVE_NORMAL_PRIORITY_CLASS,
            SPEED,
            0,
            MEMORY_PRIORITY_NORMAL,
        ),
        Level::Usual => (NORMAL_PRIORITY_CLASS, 0, 0, MEMORY_PRIORITY_NORMAL),
        Level::Low => (
            BELOW_NORMAL_PRIORITY_CLASS,
            SPEED,
            SPEED,
            MEMORY_PRIORITY_NORMAL,
        ),
        Level::Lowest => (IDLE_PRIORITY_CLASS, SPEED, SPEED, MEMORY_PRIORITY_VERY_LOW),
    };
    let throttling = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: said,
        StateMask: slow,
    };
    let memory = MEMORY_PRIORITY_INFORMATION {
        MemoryPriority: memory,
    };
    // SAFETY: the caller's handle is open, and each structure is as long as the call is told.
    let done = unsafe {
        check(SetPriorityClass(process, class))
            .and_then(|()| {
                check(SetProcessInformation(
                    process,
                    ProcessPowerThrottling,
                    std::ptr::from_ref(&throttling).cast(),
                    size_of_val(&throttling) as u32,
                ))
            })
            .and_then(|()| {
                check(SetProcessInformation(
                    process,
                    ProcessMemoryPriority,
                    std::ptr::from_ref(&memory).cast(),
                    size_of_val(&memory) as u32,
                ))
            })
    };
    match done {
        // One that ended meanwhile needs none.
        Err(_) if ended(process) => Ok(()),
        done => done,
    }
}

fn ended(process: HANDLE) -> bool {
    // SAFETY: the handle is open; the call does not wait.
    unsafe { WaitForSingleObject(process, 0) == WAIT_OBJECT_0 }
}

/// Whether this process has a class that another program's work can keep from every processor.
pub(crate) fn low() -> bool {
    // SAFETY: a plain call on this process's own handle.
    let class = unsafe { GetPriorityClass(GetCurrentProcess()) };
    class == BELOW_NORMAL_PRIORITY_CLASS || class == IDLE_PRIORITY_CLASS
}

/// A thread of a low process that runs ahead of its process's class, because the kernel waits for
/// what it does. Until this is dropped, by the thread that made it.
pub(crate) struct Ahead(());

impl Ahead {
    /// The calling thread runs ahead, if its process is a low one.
    pub(crate) fn now() -> Option<Ahead> {
        low().then(|| {
            // It only takes longer where the host refuses.
            // SAFETY: a plain call on this thread's own handle.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
            Ahead(())
        })
    }

    /// The calling thread always runs ahead: it only ever does what the kernel waits for.
    pub(crate) fn always() {
        // SAFETY: as in `now`.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    }

    /// The thread of `thread` runs ahead from now on, if this process is a low one, until it
    /// calls [`Ahead::over`]. Whether it does.
    pub(crate) fn other(thread: BorrowedHandle<'_>) -> bool {
        // SAFETY: the handle is open, and is of a thread of this process.
        low()
            && unsafe {
                SetThreadPriority(
                    thread.as_raw_handle() as HANDLE,
                    THREAD_PRIORITY_TIME_CRITICAL,
                )
            } != 0
    }

    /// The calling thread runs as its process does again.
    pub(crate) fn over() {
        // SAFETY: as in `now`.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) };
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        Ahead::over();
    }
}
