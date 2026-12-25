// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! The kernel's process's own end of a pipe the host's service serves it, as a stream the
//! protocol's frames go over: one thread may wait in a read while another writes, and a closer
//! ends both at once. Nothing here waits on a timer; a read sleeps until bytes come, the pipe
//! closes or the closer is used.

use dsx_kernel::links::{open_made_by, open_own, Keeper};
use dsx_transport::stream::{FramedConnection, StreamSocket};
use dsx_transport::{Closer, Connection};
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// A connection over the pipe at `place`, which must be the service's.
pub fn connect(place: &str) -> io::Result<Box<dyn Connection>> {
    over(open_own(place, Keeper::Service)?)
}

/// [`connect`], to a service that is a program of the user `user` (an `S-1-...` string).
pub fn connect_to_users(place: &str, user: &str) -> io::Result<Box<dyn Connection>> {
    over(open_made_by(place, user)?)
}

fn over(pipe: OwnedHandle) -> io::Result<Box<dyn Connection>> {
    let pipe = Arc::new(pipe);
    let stop = Arc::new(event()?);
    let stream = ServicePipe::new(pipe, stop)?;
    Ok(Box::new(FramedConnection::new(stream)))
}

/// A manual-reset event, not set.
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: no name and no security of its own; the handle is this call's.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and nobody else has it.
    Ok(unsafe { OwnedHandle::from_raw_handle(event) })
}

/// One handle on the pipe, with an event of its own for its reads and writes, and the stop
/// every handle on the pipe shares.
pub struct ServicePipe {
    pipe: Arc<OwnedHandle>,
    done: OwnedHandle,
    stop: Arc<OwnedHandle>,
    read_timeout: Option<Duration>,
}

impl ServicePipe {
    fn new(pipe: Arc<OwnedHandle>, stop: Arc<OwnedHandle>) -> io::Result<ServicePipe> {
        Ok(ServicePipe {
            pipe,
            done: event()?,
            stop,
            read_timeout: None,
        })
    }

    /// The stream over an end of a pipe that another program is connected to.
    pub(crate) fn served(pipe: OwnedHandle) -> io::Result<ServicePipe> {
        ServicePipe::new(Arc::new(pipe), Arc::new(event()?))
    }

    fn stopped(&self) -> bool {
        // SAFETY: an event of this stream.
        unsafe { WaitForSingleObject(self.stop.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }

    /// Starts one read or write with `start`, and sleeps until it is done, `timeout` passes or
    /// the stop is set.
    fn run(
        &self,
        timeout: Option<Duration>,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        if self.stopped() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let pipe = self.pipe.as_raw_handle();
        // SAFETY: plain data, for which zero is the start.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = self.done.as_raw_handle();
        let mut moved = 0u32;
        if start(pipe, &mut overlapped) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
            let waits = [self.done.as_raw_handle(), self.stop.as_raw_handle()];
            let limit = timeout.map_or(INFINITE, |left| {
                left.as_millis().min(u128::from(INFINITE - 1)) as u32
            });
            // SAFETY: two events of this stream.
            let woken = unsafe { WaitForMultipleObjects(2, waits.as_ptr(), 0, limit) };
            if woken != WAIT_OBJECT_0 {
                // SAFETY: cancels this operation and waits for it to end, so neither the
                // OVERLAPPED nor the buffer is used after this returns.
                let finished = unsafe {
                    CancelIoEx(pipe, &overlapped);
                    GetOverlappedResult(pipe, &overlapped, &mut moved, 1)
                };
                // Done just before it was cancelled: its bytes count.
                if finished != 0 && moved > 0 {
                    return Ok(moved as usize);
                }
                return Err(if woken == WAIT_OBJECT_0 + 1 {
                    io::ErrorKind::ConnectionAborted.into()
                } else {
                    io::ErrorKind::TimedOut.into()
                });
            }
        }
        // SAFETY: the operation is done.
        if unsafe { GetOverlappedResult(pipe, &overlapped, &mut moved, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(moved as usize)
    }
}

fn closed(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(code) if code == ERROR_BROKEN_PIPE as i32 || code == ERROR_PIPE_NOT_CONNECTED as i32
    ) || error.kind() == io::ErrorKind::ConnectionAborted
}

impl Read for ServicePipe {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let (to, room) = (
            bytes.as_mut_ptr(),
            bytes.len().min(u32::MAX as usize) as u32,
        );
        // SAFETY: the room outlives the read, which `run` waits for.
        match self.run(self.read_timeout, |pipe, overlapped| unsafe {
            ReadFile(pipe, to, room, std::ptr::null_mut(), overlapped)
        }) {
            // The service gone, or the closer used: the end of the stream.
            Err(error) if closed(&error) => Ok(0),
            other => other,
        }
    }
}

impl Write for ServicePipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let (from, length) = (bytes.as_ptr(), bytes.len().min(u32::MAX as usize) as u32);
        // SAFETY: the bytes outlive the write, which `run` waits for.
        self.run(None, |pipe, overlapped| unsafe {
            WriteFile(pipe, from, length, std::ptr::null_mut(), overlapped)
        })
        .map_err(|error| {
            if closed(&error) {
                io::ErrorKind::BrokenPipe.into()
            } else {
                error
            }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl StreamSocket for ServicePipe {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.read_timeout = timeout;
        Ok(())
    }

    /// Ends every wait on the pipe. The service reads the end of the stream once the last
    /// handle on it is dropped.
    fn shutdown(&mut self) {
        // SAFETY: an event of this stream.
        unsafe { SetEvent(self.stop.as_raw_handle()) };
    }

    fn try_clone(&self) -> io::Result<ServicePipe> {
        ServicePipe::new(Arc::clone(&self.pipe), Arc::clone(&self.stop))
    }

    fn closer(&self) -> io::Result<Closer> {
        let stop = Arc::clone(&self.stop);
        Ok(Closer::new(move || {
            // SAFETY: an event of the stream, which this keeps.
            unsafe { SetEvent(stop.as_raw_handle()) };
        }))
    }
}
