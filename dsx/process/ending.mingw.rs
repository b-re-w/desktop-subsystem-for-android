//! What Windows tells of the ends of a guest process's threads, and its barrier for all of them.

use crate::child::Child;
use dsx_syscall::Stops;
use std::ffi::c_void;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null;
use std::sync::Arc;
use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CloseThreadpoolWait, CreateThreadpoolWait, FlushProcessWriteBuffers, GetProcessId,
    GetProcessIdOfThread, OpenThread, SetThreadpoolWait, WaitForSingleObject,
    WaitForThreadpoolWaitCallbacks, PTP_CALLBACK_INSTANCE, PTP_WAIT,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SYNCHRONIZE,
};

/// Every processor that runs a thread of this process goes through a full barrier before this returns.
pub(crate) fn all_see() {
    // SAFETY: a plain call.
    unsafe { FlushProcessWriteBuffers() };
}

/// Whether the thread of `thread` has ended.
pub(crate) fn has_ended(thread: &OwnedHandle) -> bool {
    // SAFETY: the handle is open, and nothing waits.
    unsafe { WaitForSingleObject(thread.as_raw_handle() as HANDLE, 0) == WAIT_OBJECT_0 }
}

/// Tells a guest process on its line of stops when a thread of it ends, until this goes.
pub(crate) struct ThreadEnd {
    wait: PTP_WAIT,
    stops: *const Stops,
    /// The wait is for it.
    _thread: OwnedHandle,
}

// SAFETY: the wait may be ended by any thread, and the line is one that any may use.
unsafe impl Send for ThreadEnd {}
// SAFETY: as above.
unsafe impl Sync for ThreadEnd {}

unsafe extern "system" fn ended(
    _instance: PTP_CALLBACK_INSTANCE,
    stops: *mut c_void,
    _wait: PTP_WAIT,
    _result: u32,
) {
    // SAFETY: `ThreadEnd` has a hold on the line until no call of this runs any more.
    unsafe { &*stops.cast::<Stops>() }.lost();
}

impl ThreadEnd {
    /// Of the thread that the process of `child` says is its `thread`. `None` when it is none of its
    /// threads, or gone already.
    pub(crate) fn of(child: &Child, thread: u32, stops: &Arc<Stops>) -> Option<Self> {
        let rights = THREAD_SYNCHRONIZE | THREAD_QUERY_LIMITED_INFORMATION;
        // SAFETY: plain calls; the handle is this function's own.
        let thread = unsafe {
            let handle = OpenThread(rights, 0, thread);
            if handle.is_null() {
                return None;
            }
            OwnedHandle::from_raw_handle(handle as _)
        };
        let raw = thread.as_raw_handle() as HANDLE;
        // SAFETY: both handles are open.
        let its = unsafe {
            GetProcessIdOfThread(raw) == GetProcessId(child.as_handle().as_raw_handle() as HANDLE)
        };
        if !its {
            return None;
        }
        let stops = Arc::into_raw(stops.clone());
        // SAFETY: the line lives until `drop` takes the hold back, after the last call.
        let wait = unsafe { CreateThreadpoolWait(Some(ended), stops.cast_mut().cast(), null()) };
        if wait == 0 {
            // SAFETY: nobody else has it.
            drop(unsafe { Arc::from_raw(stops) });
            return None;
        }
        // SAFETY: the thread's handle stays open until the wait is over.
        unsafe { SetThreadpoolWait(wait, raw, null()) };
        Some(Self {
            wait,
            stops,
            _thread: thread,
        })
    }
}

impl Drop for ThreadEnd {
    fn drop(&mut self) {
        // SAFETY: the wait is this value's own. No call of `ended` runs after the second one, so nobody
        // uses the line of this hold any more.
        unsafe {
            SetThreadpoolWait(self.wait, std::ptr::null_mut(), null());
            WaitForThreadpoolWaitCallbacks(self.wait, 1);
            CloseThreadpoolWait(self.wait);
            drop(Arc::from_raw(self.stops));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Leaving, Within};
    use super::all_see;
    use std::sync::Arc;

    #[test]
    fn x_fr35_no_thread_is_missed_that_enters_as_the_process_is_asked() {
        for _ in 0..200 {
            let leaving = Arc::new(Leaving::default());
            let threads: Vec<_> = (0..4).map(|_| Arc::new(Within::default())).collect();
            let run: Vec<_> = (threads.iter().cloned())
                .map(|within| {
                    let leaving = leaving.clone();
                    std::thread::spawn(move || {
                        while leaving.enters(&within) {
                            leaving.is_out(&within);
                        }
                    })
                })
                .collect();
            assert!(leaving.begin(all_see));
            leaving.wait(&threads);
            for thread in run {
                thread.join().unwrap();
            }
            assert!(!threads.iter().any(|it| it.is()));
        }
    }
}
