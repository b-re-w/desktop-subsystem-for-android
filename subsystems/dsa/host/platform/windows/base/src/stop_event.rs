//! The event a waiting transport thread sleeps on beside its I/O, so that another thread can
//! end the wait at once.
//!
//! Winsock does not wake a thread blocked on a socket when another thread shuts the socket
//! down, and a pipe read waits on its own event. So each Windows listener and connection
//! keeps a manual-reset event that its [`Closer`] sets, and every wait is a
//! `WaitForMultipleObjects` on that event and the I/O's own. Once set it stays set, so every
//! later wait ends at once too.

use std::ffi::c_void;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dsa_transport::Closer;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    RegisterWaitForSingleObject, SetEvent, UnregisterWaitEx, WaitForMultipleObjects,
    WaitForSingleObject, INFINITE, WT_EXECUTEONLYONCE,
};

use dsx_base::user::OwnedHandle;
use dsx_base::wait::new_event;
pub use dsx_base::wait::{deadline_after, wait_until_deadline, wait_until_deadline_for};

/// A manual-reset event that, once set, ends every wait made with it.
pub struct StopEvent(OwnedHandle);

impl StopEvent {
    pub fn new() -> io::Result<Arc<StopEvent>> {
        Ok(Arc::new(StopEvent(new_event()?)))
    }

    pub fn set(&self) {
        // SAFETY: a valid event handle this value owns.
        unsafe { SetEvent(self.0 .0) };
    }

    pub fn is_set(&self) -> bool {
        // SAFETY: a valid event handle; a zero wait only reads its state.
        unsafe { WaitForSingleObject(self.0 .0, 0) == WAIT_OBJECT_0 }
    }

    /// The event's handle, for a wait of the caller's own; it stays open while this value
    /// lives.
    pub fn handle(&self) -> HANDLE {
        self.0 .0
    }

    /// A closer that sets this event.
    pub fn closer(self: &Arc<StopEvent>) -> Closer {
        let event = Arc::clone(self);
        Closer::new(move || event.set())
    }

    /// Waits until `other` is signalled, this event is set or `timeout` passes (never, when
    /// `None`). This event wins when both are, so an ended wait never takes more I/O.
    pub fn wait_with(&self, other: HANDLE, timeout: Option<Duration>) -> io::Result<Woken> {
        self.wait_with_until(other, deadline_after(timeout))
    }

    /// [`wait_with`](Self::wait_with), until `deadline` (never, when `None`). It reports
    /// [`Woken::TimedOut`] only once the deadline has passed.
    pub fn wait_with_until(&self, other: HANDLE, deadline: Option<Instant>) -> io::Result<Woken> {
        let handles = [self.0 .0, other];
        let waited = wait_until_deadline(deadline, |millis| {
            // SAFETY: two valid handles that outlive the wait.
            unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, millis) }
        });
        match waited {
            WAIT_OBJECT_0 => Ok(Woken::Stopped),
            w if w == WAIT_OBJECT_0 + 1 => Ok(Woken::Signalled),
            WAIT_TIMEOUT => Ok(Woken::TimedOut),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

/// What ended a [`StopEvent::wait_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Woken {
    Stopped,
    Signalled,
    TimedOut,
}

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

    /// Deadlines from under a millisecond to a few ticks, spread so they fall at every point
    /// of the system's clock tick: a wait that ends on the tick before its deadline shows up
    /// in some of them.
    fn short_deadlines() -> impl Iterator<Item = Duration> {
        (0..120u64).map(|i| Duration::from_micros(300 + (i * 7_919) % 40_000))
    }

    #[test]
    fn nfr3_a_wait_with_the_stop_never_times_out_before_its_deadline() {
        let stop = StopEvent::new().unwrap();
        let never = crate::pipe::new_event().unwrap();
        for timeout in short_deadlines() {
            let deadline = Instant::now() + timeout;
            let woken = stop.wait_with_until(never.0, Some(deadline)).unwrap();
            let now = Instant::now();
            assert_eq!(woken, Woken::TimedOut);
            assert!(
                now >= deadline,
                "a wait of {timeout:?} timed out {:?} before its deadline",
                deadline - now
            );
            // The timeout form keeps the same promise, counted from the call.
            let called = Instant::now();
            let woken = stop.wait_with(never.0, Some(timeout)).unwrap();
            assert_eq!(woken, Woken::TimedOut);
            assert!(called.elapsed() >= timeout);
        }
    }

    #[test]
    fn nfr3_the_object_or_the_stop_still_ends_a_wait_at_once() {
        let stop = StopEvent::new().unwrap();
        let ready = crate::pipe::new_event().unwrap();
        // SAFETY: an event this test owns.
        unsafe { SetEvent(ready.0) };
        let far = Instant::now() + Duration::from_secs(60);
        let started = Instant::now();
        assert_eq!(
            stop.wait_with_until(ready.0, Some(far)).unwrap(),
            Woken::Signalled
        );
        stop.set();
        assert_eq!(
            stop.wait_with_until(ready.0, Some(far)).unwrap(),
            Woken::Stopped
        );
        assert!(started.elapsed() < Duration::from_secs(30));
    }
}
