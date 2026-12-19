//! A socket of Windows, or a handle for echo requests of ICMP, for a process that hands it to
//! another.

use dsx_syscall::channel::Socket as Kind;
use std::io::{Error, Result};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    Icmp6CreateFile, IcmpCloseHandle, IcmpCreateFile,
};
use windows_sys::Win32::Networking::WinSock::{
    closesocket, WSAGetLastError, WSASocketW, WSAStartup, AF_INET, AF_INET6, INVALID_SOCKET,
    IPPROTO_TCP, IPPROTO_UDP, SOCKET, SOCK_DGRAM, SOCK_STREAM, WSADATA, WSA_FLAG_NO_HANDLE_INHERIT,
    WSA_FLAG_OVERLAPPED,
};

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

/// The host sends echo requests for any program, which has no socket for ICMP without privileges.
fn echoes(ipv6: bool) -> Result<Socket> {
    // SAFETY: the calls take nothing.
    let handle = unsafe {
        if ipv6 {
            Icmp6CreateFile()
        } else {
            IcmpCreateFile()
        }
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(Error::last_os_error());
    }
    Ok(Socket::Echoes(handle))
}

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: this value's own, open.
        unsafe {
            match *self {
                Self::Socket(socket) => {
                    closesocket(socket);
                }
                Self::Echoes(handle) => {
                    IcmpCloseHandle(handle);
                }
            }
        }
    }
}
