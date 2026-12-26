//! Has Windows run a thread of another process.
//!
//! Any program of the same user may suspend it, one time for each time it is to be resumed
//! (`SuspendThread`), and the priority of its process and its efficiency mode may keep it from every
//! processor. A thread's own priority and power throttling go before its process's: with
//! `THREAD_PRIORITY_TIME_CRITICAL` it has the priority 15 in a process of any class but the realtime
//! one. A debugger that stopped the process keeps its threads in a way no other program undoes.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{
    GetPriorityClass, GetProcessIdOfThread, GetThreadPriority, OpenProcess, OpenThread,
    ResumeThread, SetThreadInformation, SetThreadPriority, SuspendThread, ThreadPowerThrottling,
    BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, PROCESS_QUERY_LIMITED_INFORMATION,
    THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
    THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_TIME_CRITICAL, THREAD_QUERY_INFORMATION,
    THREAD_SET_INFORMATION, THREAD_SUSPEND_RESUME,
};

/// What a call that gives how often a thread was suspended gives when it failed.
const FAILED: u32 = u32::MAX;

/// A thread that runs until this is dropped. Then it is suspended as often as it was, and has its
/// process's priority again.
pub(super) struct Driven {
    thread: HANDLE,
    /// How often it was suspended.
    suspended: u32,
    /// Its priority, if it was another.
    priority: Option<i32>,
}

// SAFETY: the handle is of a thread of another process, which any thread may use.
unsafe impl Send for Driven {}

impl Driven {
    /// The thread of `process` that the process says is `thread`. `None` when it is none of its
    /// threads, or has ended.
    pub(super) fn new(process: u32, thread: u32) -> Option<Driven> {
        let rights = THREAD_SUSPEND_RESUME | THREAD_SET_INFORMATION | THREAD_QUERY_INFORMATION;
        // SAFETY: a plain call. The handle is closed when this value goes.
        let thread = unsafe { OpenThread(rights, 0, thread) };
        if thread.is_null() {
            return None;
        }
        let driven = Driven {
            thread,
            suspended: 0,
            priority: None,
        };
        // SAFETY: the handle is open.
        (unsafe { GetProcessIdOfThread(thread) } == process).then_some(driven)
    }

    /// Whether the thread is suspended, or of a process whose class is below what programs usually have:
    /// one that a processor may never come to on a busy computer.
    pub(super) fn is_held_back(&self) -> bool {
        // SAFETY: the handle is open. A thread that is not suspended stays as it is for this, and one that
        // is stays so: what is taken back here is given again at once.
        let suspended = unsafe {
            match ResumeThread(self.thread) {
                0 | FAILED => false,
                _ => SuspendThread(self.thread) != FAILED,
            }
        };
        suspended || self.is_behind()
    }

    fn is_behind(&self) -> bool {
        // SAFETY: plain calls. The process of a thread whose handle is open keeps its number, and the
        // handle that is opened is closed once.
        let class = unsafe {
            let process = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                GetProcessIdOfThread(self.thread),
            );
            if process.is_null() {
                return false;
            }
            let class = GetPriorityClass(process);
            CloseHandle(process);
            class
        };
        matches!(class, IDLE_PRIORITY_CLASS | BELOW_NORMAL_PRIORITY_CLASS)
    }

    /// The thread runs, whatever was done to it since the last time.
    pub(super) fn run(&mut self) {
        // It goes before others first, so that it does as soon as it goes on.
        // SAFETY: the handle is open, here and below.
        let priority = unsafe { GetThreadPriority(self.thread) };
        if priority != THREAD_PRIORITY_TIME_CRITICAL {
            // SAFETY: as above.
            unsafe { SetThreadPriority(self.thread, THREAD_PRIORITY_TIME_CRITICAL) };
            if self.priority.is_none() {
                self.priority = Some(priority);
                self.throttled_by(THREAD_POWER_THROTTLING_EXECUTION_SPEED);
            }
        }
        loop {
            // SAFETY: as above.
            match unsafe { ResumeThread(self.thread) } {
                0 | FAILED => return,
                before => {
                    self.suspended += 1;
                    if before == 1 {
                        return;
                    }
                }
            }
        }
    }

    /// Of the ways to save power that `mask` names, the thread has none, and of the others Windows
    /// decides.
    fn throttled_by(&self, mask: u32) {
        let state = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: mask,
            StateMask: 0,
        };
        // SAFETY: the structure is as long as the call is told.
        unsafe {
            SetThreadInformation(
                self.thread,
                ThreadPowerThrottling,
                std::ptr::from_ref(&state).cast(),
                size_of_val(&state) as u32,
            )
        };
    }
}

impl Drop for Driven {
    fn drop(&mut self) {
        // SAFETY: the handle is open, and closed once.
        unsafe {
            if let Some(priority) = self.priority {
                SetThreadPriority(self.thread, priority);
                self.throttled_by(0);
            }
            for _ in 0..self.suspended {
                SuspendThread(self.thread);
            }
            CloseHandle(self.thread);
        }
    }
}

#[cfg(test)]
pub(super) use testing::{
    ahead, put_all_behind, put_beside_others, suspend, suspended, this_thread,
};

#[cfg(test)]
mod testing {
    use super::*;
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, SetPriorityClass, NORMAL_PRIORITY_CLASS, PROCESS_CREATION_FLAGS,
        PROCESS_SET_INFORMATION,
    };

    pub(in super::super) fn this_thread() -> u32 {
        // SAFETY: a plain question.
        unsafe { GetCurrentThreadId() }
    }

    fn with<T>(process: u32, thread: u32, run: impl FnOnce(HANDLE) -> T) -> T {
        run(Driven::new(process, thread).unwrap().thread)
    }

    pub(in super::super) fn suspend(process: u32, thread: u32) {
        // SAFETY: the handle is open.
        with(process, thread, |thread| unsafe { SuspendThread(thread) });
    }

    pub(in super::super) fn suspended(process: u32, thread: u32) -> bool {
        // SAFETY: as above.
        with(process, thread, |thread| unsafe {
            let before = SuspendThread(thread);
            ResumeThread(thread);
            before != 0
        })
    }

    pub(in super::super) fn ahead(process: u32, thread: u32) -> bool {
        // SAFETY: as above.
        with(process, thread, |thread| unsafe {
            GetThreadPriority(thread) == THREAD_PRIORITY_TIME_CRITICAL
        })
    }

    pub(in super::super) fn put_all_behind(process: u32) {
        put(process, IDLE_PRIORITY_CLASS);
    }

    /// The process has the class that programs usually have, and not that of the one that made it.
    pub(in super::super) fn put_beside_others(process: u32) {
        put(process, NORMAL_PRIORITY_CLASS);
    }

    fn put(process: u32, class: PROCESS_CREATION_FLAGS) {
        // SAFETY: plain calls, and the handle is closed once.
        unsafe {
            let process = OpenProcess(PROCESS_SET_INFORMATION, 0, process);
            assert_ne!(SetPriorityClass(process, class), 0);
            CloseHandle(process);
        }
    }
}
