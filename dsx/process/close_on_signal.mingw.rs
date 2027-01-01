//! Ending a wait for a connection when a program ends, without a thread for it.

use std::ffi::c_void;
use std::io;

use dsx_transport::Closer;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Threading::{
    RegisterWaitForSingleObject, UnregisterWaitEx, INFINITE, WT_EXECUTEONLYONCE,
};

/// Uses a [`Closer`] once a kernel object is signalled (a process ending, say), through a
/// wait the system thread pool keeps, so no thread of this process waits or looks for it.
/// Dropping it cancels the wait; the object must stay open until then.
pub struct CloseOnSignal {
    wait: HANDLE,
    /// The closer the callback uses, owned here and freed once the wait is gone.
    context: *mut Closer,
}

// SAFETY: the wait handle may be unregistered from any thread, and the closer is Send + Sync.
unsafe impl Send for CloseOnSignal {}

unsafe extern "system" fn close_on_signal(context: *mut c_void, _timed_out: bool) {
    // SAFETY: the context is the closer `CloseOnSignal::new` boxed, which lives until the
    // wait is unregistered and every callback has returned.
    let closer = unsafe { &*(context as *const Closer) };
    closer.close();
}

impl CloseOnSignal {
    // `object` is a handle the system checks when the wait is registered, not a pointer this
    // function reads.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn new(object: HANDLE, closer: Closer) -> io::Result<CloseOnSignal> {
        let context = Box::into_raw(Box::new(closer));
        let mut wait: HANDLE = std::ptr::null_mut();
        // SAFETY: a valid object handle, a callback with the right signature and a context
        // that outlives the wait (freed in Drop, after the wait is unregistered).
        let registered = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                object,
                Some(close_on_signal),
                context as *const c_void,
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
        };
        if registered == 0 {
            let error = io::Error::last_os_error();
            // SAFETY: nothing else holds the context when the registration failed.
            drop(unsafe { Box::from_raw(context) });
            return Err(error);
        }
        Ok(CloseOnSignal { wait, context })
    }
}

impl Drop for CloseOnSignal {
    fn drop(&mut self) {
        // SAFETY: the wait this value registered; INVALID_HANDLE_VALUE makes the call return
        // only after a callback in progress has finished, so the context is free to go.
        unsafe { UnregisterWaitEx(self.wait, INVALID_HANDLE_VALUE) };
        // SAFETY: boxed in `new`, and no callback can use it any more.
        drop(unsafe { Box::from_raw(self.context) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsx_base::wait::new_event;
    use windows_sys::Win32::System::Threading::SetEvent;

    #[test]
    fn nfr3_the_closer_is_used_once_the_object_is_signalled_and_not_after_a_drop() {
        let (told, used) = std::sync::mpsc::channel();
        let closer = |told: std::sync::mpsc::Sender<()>| {
            Closer::new(move || {
                let _ = told.send(());
            })
        };
        let kept = new_event().unwrap();
        let waiting = CloseOnSignal::new(kept.0, closer(told.clone())).unwrap();
        // SAFETY: an event of this test's own.
        unsafe { SetEvent(kept.0) };
        let long = std::time::Duration::from_secs(30);
        assert_eq!(used.recv_timeout(long), Ok(()));
        drop(waiting);
        let dropped = new_event().unwrap();
        drop(CloseOnSignal::new(dropped.0, closer(told)).unwrap());
        // SAFETY: an event of this test's own.
        unsafe { SetEvent(dropped.0) };
        // The last sender went with the closer, and nothing was sent.
        assert_eq!(used.recv(), Err(std::sync::mpsc::RecvError));
    }
}
