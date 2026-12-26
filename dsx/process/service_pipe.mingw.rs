// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! The kernel's process's own end of a pipe the host's service serves it, as a stream the
//! protocol's frames go over: one thread may wait in a read while another writes, and a closer
//! ends both at once. Nothing here waits on a timer; a read sleeps until bytes come, the pipe
//! closes or the closer is used.

use crate::pipe::{self, event, length, raw, set};
use dsx_kernel::links::{open_made_by, open_own, Keeper};
use dsx_transport::stream::{FramedConnection, StreamSocket};
use dsx_transport::{Closer, Connection};
use std::io::{self, Read, Write};
use std::os::windows::io::OwnedHandle;
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Threading::{
    WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::System::IO::OVERLAPPED;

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
        unsafe { WaitForSingleObject(raw(&self.stop), 0) == WAIT_OBJECT_0 }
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
        // What ended the wait, when there was one.
        let mut woken = None;
        let moved = pipe::run(&self.pipe, &self.done, start, || {
            let waits = [raw(&self.done), raw(&self.stop)];
            let limit = timeout.map_or(INFINITE, |left| {
                left.as_millis().min(u128::from(INFINITE - 1)) as u32
            });
            // SAFETY: two events of this stream.
            let first = unsafe { WaitForMultipleObjects(2, waits.as_ptr(), 0, limit) };
            woken = Some(first);
            first == WAIT_OBJECT_0
        })?;
        match moved {
            Some(moved) if matches!(woken, None | Some(WAIT_OBJECT_0)) => Ok(moved),
            // Done just before it was cancelled: its bytes count.
            Some(moved) if moved > 0 => Ok(moved),
            _ if woken == Some(WAIT_OBJECT_0 + 1) => Err(io::ErrorKind::ConnectionAborted.into()),
            _ => Err(io::ErrorKind::TimedOut.into()),
        }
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
        let (to, room) = (bytes.as_mut_ptr(), length(bytes.len()));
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
        let (from, length) = (bytes.as_ptr(), length(bytes.len()));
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
        set(&self.stop);
    }

    fn try_clone(&self) -> io::Result<ServicePipe> {
        ServicePipe::new(Arc::clone(&self.pipe), Arc::clone(&self.stop))
    }

    fn closer(&self) -> io::Result<Closer> {
        let stop = Arc::clone(&self.stop);
        Ok(Closer::new(move || set(&stop)))
    }
}
