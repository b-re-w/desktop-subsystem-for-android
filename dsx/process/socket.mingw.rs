//! A socket of Windows, or the end of a pipe that carries echo requests of ICMP, for a process
//! that hands it to another.

use dsx_syscall::channel::Socket as Kind;
use std::io::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
use windows_sys::Win32::Networking::WinSock::{
    closesocket, WSAGetLastError, WSASocketW, WSAStartup, AF_INET, AF_INET6, INVALID_SOCKET,
    IPPROTO_TCP, IPPROTO_UDP, SOCKET, SOCK_DGRAM, SOCK_STREAM, WSADATA, WSA_FLAG_NO_HANDLE_INHERIT,
    WSA_FLAG_OVERLAPPED,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The version of the host's sockets this asks for: 2.2.
const VERSION: u16 = 0x0202;

/// The host's sockets are ready for use. A process whose program never reaches the network never
/// loads them.
fn started() -> Result<()> {
    static STARTED: OnceLock<i32> = OnceLock::new();
    let error = *STARTED.get_or_init(|| {
        // SAFETY: zeros are a fresh one, which the call writes.
        unsafe {
            let mut about: WSADATA = std::mem::zeroed();
            WSAStartup(VERSION, &mut about)
        }
    });
    match error {
        0 => Ok(()),
        error => Err(Error::from_raw_os_error(error)),
    }
}

pub(crate) enum Socket {
    Socket(SOCKET),
    Echoes(HANDLE),
}

impl Socket {
    pub(crate) fn new(kind: Kind) -> Result<Self> {
        if kind.echoes {
            return echoes(kind.ipv6);
        }
        started()?;
        let family = if kind.ipv6 { AF_INET6 } else { AF_INET };
        let (sort, protocol) = if kind.datagrams {
            (SOCK_DGRAM, IPPROTO_UDP)
        } else {
            (SOCK_STREAM, IPPROTO_TCP)
        };
        // SAFETY: the call takes values only.
        let socket = unsafe {
            WSASocketW(
                family.into(),
                sort,
                protocol,
                std::ptr::null(),
                0,
                WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
            )
        };
        if socket == INVALID_SOCKET {
            // SAFETY: nothing was called since.
            return Err(Error::from_raw_os_error(unsafe { WSAGetLastError() }));
        }
        Ok(Self::Socket(socket))
    }

    pub(crate) fn handle(&self) -> usize {
        match *self {
            Self::Socket(socket) => socket,
            Self::Echoes(handle) => handle as usize,
        }
    }
}

/// The host sends echo requests for any program outside a container, which has no socket for ICMP
/// without privileges. The kernel's process hands its requests over the pipe whose end this is.
fn echoes(ipv6: bool) -> Result<Socket> {
    let pipe = crate::echoes::open(ipv6)?;
    Ok(Socket::Echoes(pipe as HANDLE))
}

/// A socket for the kernel's process to take a handle of. This process keeps a handle alone, which goes
/// as any handle does: `closesocket` ends what is under way on the socket, also what the kernel's process
/// began on its own handle. So that is called here, before anybody else has the socket.
pub(crate) struct ForKernel(OwnedHandle);

impl ForKernel {
    pub(crate) fn new(kind: Kind) -> Result<Self> {
        let made = Socket::new(kind)?;
        let mut kept: HANDLE = std::ptr::null_mut();
        // SAFETY: a handle of this process's, open, and room for another.
        let done = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                made.handle() as HANDLE,
                GetCurrentProcess(),
                &mut kept,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if done == 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: made just now, and nobody else has it.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(kept) }))
    }

    pub(crate) fn handle(&self) -> usize {
        self.0.as_raw_handle() as usize
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: this value's own, open.
        unsafe {
            match *self {
                Self::Socket(socket) => {
                    closesocket(socket);
                }
                Self::Echoes(pipe) => {
                    CloseHandle(pipe);
                }
            }
        }
    }
}
