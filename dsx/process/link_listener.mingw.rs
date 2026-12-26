// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! The place as a named pipe: owned by the user, open to nobody else but the container it is for,
//! and closed to other computers. The first instance is made as the first of its name, so no other
//! program has the name already.

use super::Carries;
use crate::contain::host::guests::kernel_of;
use crate::service_pipe::ServicePipe;
use dsx_base::user::current_user_sid;
use dsx_base::wait::{deadline_after, new_event, wait_until_deadline};
use dsx_files::folder::Passing;
use dsx_kernel::links::{open_own, Keeper};
use dsx_transport::stream::{FramedConnection, RawStreamConnection};
use dsx_transport::{Closer, Connection, Listener, TransportError};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    LocalFree, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
};
use windows_sys::Win32::System::Threading::{SetEvent, WaitForMultipleObjects};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// The room the pipe keeps for bytes on their way.
const ROOM: u32 = 64 * 1024;

/// Reading from a pipe and writing to it (`FILE_GENERIC_READ | FILE_GENERIC_WRITE`), without the
/// right to serve it too (`FILE_CREATE_PIPE_INSTANCE`).
const USE_PIPE: u32 = 0x12_019b;

/// Listens at a pipe.
pub struct LinkListener {
    place: Vec<u16>,
    /// Who may open it, as the host writes it.
    who: Vec<u16>,
    carries: Carries,
    /// The instance the next program connects to. There is always one, so the name stays.
    next: Option<OwnedHandle>,
    connected: OwnedHandle,
    stop: Arc<OwnedHandle>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn event() -> io::Result<OwnedHandle> {
    let event = new_event()?;
    let raw = event.0;
    std::mem::forget(event);
    // SAFETY: the event was just made, and the forgotten owner does not close it.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// One more instance of the pipe, or the first.
fn instance(place: &[u16], who: &[u16], first: bool) -> io::Result<OwnedHandle> {
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a string that ends with a zero; what is made is freed below.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            who.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let only = if first {
        FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        0
    };
    // SAFETY: the name ends with a zero, and the attributes outlive the call.
    let pipe = unsafe {
        CreateNamedPipeW(
            place.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | only,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            ROOM,
            ROOM,
            0,
            &attributes,
        )
    };
    let error = io::Error::last_os_error();
    // SAFETY: made above, and nothing uses it any more.
    unsafe { LocalFree(descriptor) };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(error);
    }
    // SAFETY: just made, and nobody else has it.
    Ok(unsafe { OwnedHandle::from_raw_handle(pipe) })
}

impl LinkListener {
    /// Listens at `place` (`\\.\pipe\<name>`), which no other program may have. `inside` is the
    /// container whose kernel's process may connect too, as [`crate::contain::Container::identity`]
    /// says it. Its guest processes may not.
    pub fn bind(place: &str, carries: Carries, inside: Option<&str>) -> io::Result<LinkListener> {
        let place = wide(place);
        let user = current_user_sid()?;
        let mut who = format!("O:{user}D:P(A;;GA;;;{user})");
        // Of a program in a container Windows asks both: that its user may, and that its
        // container may. So this lets in no other user.
        if let Some(container) = inside {
            let kernel = kernel_of(container)?;
            who.push_str(&format!("(A;;{USE_PIPE:#x};;;{kernel})"));
        }
        let who = wide(&who);
        Ok(LinkListener {
            next: Some(instance(&place, &who, true)?),
            place,
            who,
            carries,
            connected: event()?,
            stop: Arc::new(event()?),
        })
    }

    /// Waits until a program is connected to `pipe`. `false` when it left already.
    fn wait(&self, pipe: &OwnedHandle, timeout: Option<Duration>) -> Result<bool, TransportError> {
        // SAFETY: plain data, for which zero is the start.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = self.connected.as_raw_handle();
        // SAFETY: a pipe of this listener's; `overlapped` outlives the wait below, which ends
        // the operation on every way out.
        if unsafe { ConnectNamedPipe(pipe.as_raw_handle(), &mut overlapped) } != 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_PIPE_CONNECTED) => return Ok(true),
            Some(ERROR_NO_DATA) => return Ok(false),
            Some(ERROR_IO_PENDING) => {}
            _ => return Err(error.into()),
        }
        let waits = [self.stop.as_raw_handle(), self.connected.as_raw_handle()];
        let woken = wait_until_deadline(deadline_after(timeout), |millis| {
            // SAFETY: two events of this listener.
            unsafe { WaitForMultipleObjects(2, waits.as_ptr(), 0, millis) }
        });
        let mut none = 0;
        // SAFETY: ends this operation and waits until it is, so `overlapped` is free after.
        let done = unsafe {
            if woken != WAIT_OBJECT_0 + 1 {
                CancelIoEx(pipe.as_raw_handle(), &overlapped);
            }
            GetOverlappedResult(pipe.as_raw_handle(), &overlapped, &mut none, 1) != 0
        };
        match woken {
            WAIT_OBJECT_0 => Err(TransportError::Closed),
            WAIT_TIMEOUT if !done => Err(TransportError::Timeout),
            _ => Ok(done),
        }
    }
}

impl LinkListener {
    /// The next program that connects.
    fn pipe(&mut self, timeout: Option<Duration>) -> Result<OwnedHandle, TransportError> {
        loop {
            let pipe = match self.next.take() {
                Some(pipe) => pipe,
                None => instance(&self.place, &self.who, false)?,
            };
            let came = self.wait(&pipe, timeout);
            if came.is_err() {
                self.next = Some(pipe);
                came?;
                continue;
            }
            // The next program finds an instance before this one is served.
            self.next = instance(&self.place, &self.who, false).ok();
            if came == Ok(true) {
                return Ok(pipe);
            }
        }
    }

    /// Waits for a program to connect, and gives the connected pipe itself and the number of the
    /// program's process, for a service that hands the pipe to another program or that serves one
    /// program alone. Windows gives a number out again once the process ended, so whoever must
    /// know the program compares it with a process it holds open.
    pub fn accept_pipe(&mut self) -> Result<(OwnedHandle, u32), TransportError> {
        let pipe = self.pipe(None)?;
        let mut client = 0;
        // SAFETY: a connected pipe, and a number the call fills.
        if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut client) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok((pipe, client))
    }

    /// Waits for a program to connect, and gives a connection that takes open files to it.
    pub fn accept_passing(&mut self) -> Result<Passing, TransportError> {
        let (pipe, client) = self.accept_pipe()?;
        Ok(Passing::served(ServicePipe::served(pipe)?, client)?)
    }
}

impl Listener for LinkListener {
    fn accept(&mut self, timeout: Option<Duration>) -> Result<Box<dyn Connection>, TransportError> {
        Ok(handed(self.pipe(timeout)?, self.carries)?)
    }

    fn closer(&self) -> Closer {
        let stop = Arc::clone(&self.stop);
        Closer::new(move || {
            // SAFETY: an event of the listener, which this keeps.
            unsafe { SetEvent(stop.as_raw_handle()) };
        })
    }
}

/// The connection over `pipe`, which a listener connected ([`LinkListener::accept_pipe`]) in this
/// process or in the one that handed it over.
pub fn handed(pipe: OwnedHandle, carries: Carries) -> io::Result<Box<dyn Connection>> {
    let stream = ServicePipe::served(pipe)?;
    Ok(match carries {
        Carries::Frames => Box::new(FramedConnection::new(stream)),
        Carries::Bytes => Box::new(RawStreamConnection::new(stream)),
    })
}

/// Connects a program of the user to the place, which must be one of the user's own.
pub fn connect(place: &str) -> io::Result<Box<dyn Connection>> {
    let pipe = open_own(place, Keeper::User)?;
    Ok(Box::new(FramedConnection::new(ServicePipe::served(pipe)?)))
}

/// [`connect`], for a connection that brings open files, to a program that is `keeper`'s.
pub fn connect_passing(place: &str, keeper: Keeper) -> io::Result<Passing> {
    let pipe = open_own(place, keeper)?;
    Ok(Passing::connected(ServicePipe::served(pipe)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_pipe::{connect as connect_service, connect_to_users};
    use windows_sys::Win32::Foundation::ERROR_INVALID_OWNER;

    fn place(what: &str) -> String {
        format!(r"\\.\pipe\dsx-keeper-{what}-{}", std::process::id())
    }

    fn refused(connected: io::Result<Box<dyn Connection>>) {
        let why = connected
            .err()
            .expect("the pipe was taken for the service's");
        assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn l_fr20_a_service_of_the_users_is_reached_by_who_the_user_is() {
        let place = place("user");
        let mut listener = LinkListener::bind(&place, Carries::Frames, None).unwrap();
        let mut ours = connect_to_users(&place, &current_user_sid().unwrap()).unwrap();
        ours.send(b"ports").unwrap();
        let mut theirs = listener.accept(None).unwrap();
        assert_eq!(theirs.recv(None).unwrap(), b"ports");
    }

    #[test]
    fn l_fr4_a_connected_pipe_comes_with_the_process_that_connected() {
        let place = place("pipe");
        let mut listener = LinkListener::bind(&place, Carries::Bytes, None).unwrap();
        let mut ours = connect_to_users(&place, &current_user_sid().unwrap()).unwrap();
        let (pipe, client) = listener.accept_pipe().unwrap();
        assert_eq!(client, std::process::id());
        ours.send(b"window").unwrap();
        let mut theirs = handed(pipe, Carries::Frames).unwrap();
        assert_eq!(theirs.recv(None).unwrap(), b"window");
    }

    /// Whoever takes the name first has the pipe: it is not the service's for that.
    #[test]
    fn l_fr20_a_pipe_another_user_made_is_not_the_services() {
        let place = place("other");
        let user = current_user_sid().unwrap();
        // The administrators' pipe, which lets this user in. Windows lets a program with the
        // administrator's rights alone make them an owner.
        let who = wide(&format!("O:BAD:P(A;;GA;;;{user})"));
        let _pipe = match instance(&wide(&place), &who, true) {
            Err(why) if why.raw_os_error() == Some(ERROR_INVALID_OWNER as i32) => {
                eprintln!("skipped: this user can make no pipe that another owns");
                return;
            }
            made => made.unwrap(),
        };
        refused(connect_to_users(&place, &user));
    }

    /// Each has a pipe of its own: one instance is there for one that connects.
    #[test]
    fn l_fr20_this_users_pipe_is_not_the_service_of_another_user() {
        for (what, other) in [("guest", "S-1-5-21-1-2-3-501"), ("nobody", "nobody")] {
            let place = place(what);
            let _listener = LinkListener::bind(&place, Carries::Frames, None).unwrap();
            refused(connect_to_users(&place, other));
        }
    }

    #[test]
    fn l_fr20_a_pipe_a_program_with_lower_rights_made_is_not_the_services() {
        let place = place("low");
        let user = current_user_sid().unwrap();
        // As Windows labels what a program of low integrity makes.
        let who = wide(&format!("O:{user}D:P(A;;GA;;;{user})S:(ML;;NW;;;LW)"));
        let _pipe = instance(&wide(&place), &who, true).unwrap();
        refused(connect_to_users(&place, &user));
    }

    #[test]
    fn pr1_a_users_pipe_is_not_the_hosts_own_services() {
        let place = place("host");
        let _listener = LinkListener::bind(&place, Carries::Frames, None).unwrap();
        refused(connect_service(&place));
    }
}
