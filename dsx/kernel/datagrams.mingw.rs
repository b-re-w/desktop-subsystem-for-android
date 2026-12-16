//! A socket of Windows for datagrams, which a guest process made.

use super::{Place, Setting, Wanted};
use crate::links::host::Busy;
use crate::links::sockets::{self, error_number, last, last_error, number_of, Address};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::{
    self as winsock, connect, ioctlsocket, recvfrom, sendto, WSAIoctl, WSARecv, WSASendTo, FIONBIO,
    IPPROTO_IP, IPPROTO_IPV6, IPV6_DONTFRAG, IPV6_V6ONLY, IP_DONTFRAGMENT, MSG_PEEK,
    SIO_UDP_CONNRESET, SOCKADDR_STORAGE, SOCKET, SOCKET_ERROR, SOL_SOCKET, SO_RCVBUF, SO_REUSEADDR,
    WSABUF,
};

/// How many bytes the host keeps for a socket until the guest's kernel takes them. The kernel
/// counts what it keeps for the program by itself.
const ROOM: u32 = 1 << 20;

pub(super) struct Socket {
    busy: Busy,
    ipv6: bool,
}

/// A datagram the host had no room for when it was sent.
struct Late {
    place: Arc<Place>,
    bytes: Vec<u8>,
    to: Option<Address>,
}

fn anyone(ipv6: bool, port: u16) -> SocketAddr {
    match ipv6 {
        true => (Ipv6Addr::UNSPECIFIED, port).into(),
        false => (Ipv4Addr::UNSPECIFIED, port).into(),
    }
}

impl Socket {
    pub(super) fn new(
        socket: usize,
        at: SocketAddr,
        wanted: Wanted,
    ) -> Result<(Self, SocketAddr), i32> {
        let ipv6 = at.is_ipv6();
        sockets::ready();
        // SAFETY: the caller gives the socket away.
        let busy = unsafe { Busy::new(socket as HANDLE, sockets::close_socket) };
        let busy = busy.map_err(number_of)?;
        if ipv6 {
            let alone = u32::from(wanted.ipv6_alone);
            sockets::set(socket, IPPROTO_IPV6, IPV6_V6ONLY, &alone);
        }
        sockets::set(socket, SOL_SOCKET, SO_RCVBUF, &ROOM);
        if wanted.shared {
            sockets::set(socket, SOL_SOCKET, SO_REUSEADDR, &1u32);
        }
        match sockets::have(socket, at) {
            Err(_) if !wanted.exact && at.port() != 0 => {
                sockets::have(socket, anyone(ipv6, 0))?;
            }
            had => had?,
        }
        let mut at_once = 1;
        // SAFETY: a word of this function's.
        if unsafe { ioctlsocket(socket, FIONBIO, &mut at_once) } != 0 {
            return Err(last());
        }
        let this = Self { busy, ipv6 };
        this.hears_refusals(false);
        let here = sockets::here(socket).ok_or_else(last)?;
        Ok((this, here))
    }

    fn socket(&self) -> Result<SOCKET, i32> {
        (self.busy.handle())
            .map(|it| it as SOCKET)
            .ok_or(super::GONE)
    }

    /// A socket for IPv6 reaches IPv4 too, by addresses that say so.
    fn address(&self, to: SocketAddr) -> Address {
        Address::of(match to {
            SocketAddr::V4(to) if self.ipv6 => (to.ip().to_ipv6_mapped(), to.port()).into(),
            to => to,
        })
    }

    /// Whether the host says when nobody is at the port something was sent to. Only a socket
    /// with one other side is told so, as it can only be about that one.
    fn hears_refusals(&self, hears: bool) {
        let Ok(socket) = self.socket() else { return };
        let hears = u32::from(hears);
        let mut length = 0;
        // SAFETY: a word of this function's is read.
        unsafe {
            WSAIoctl(
                socket,
                SIO_UDP_CONNRESET,
                (&raw const hears).cast(),
                4,
                std::ptr::null_mut(),
                0,
                &mut length,
                std::ptr::null_mut(),
                None,
            )
        };
    }

    /// The one other side the socket is for, or none again. This side's address then.
    pub(super) fn peer(&self, to: Option<SocketAddr>) -> Result<SocketAddr, i32> {
        let socket = self.socket()?;
        // The address of nobody takes the other side away.
        let address = self.address(to.unwrap_or_else(|| anyone(self.ipv6, 0)));
        let (at, length) = address.at();
        // SAFETY: an address as long as is said.
        if unsafe { connect(socket, at, length) } != 0 && to.is_some() {
            return Err(last());
        }
        self.hears_refusals(to.is_some());
        sockets::here(socket).ok_or_else(last)
    }

    /// Whether it went at once. If not, [`Place::went`] is called once it has.
    pub(super) fn send(
        &self,
        place: &Arc<Place>,
        to: Option<SocketAddr>,
        bytes: &[u8],
    ) -> Result<bool, i32> {
        let socket = self.socket()?;
        let to = to.map(|to| self.address(to));
        let (at, length) = to.as_ref().map_or((std::ptr::null(), 0), Address::at);
        // SAFETY: the bytes and the address are read during the call.
        let sent = unsafe { sendto(socket, bytes.as_ptr(), bytes.len() as i32, 0, at, length) };
        if sent != SOCKET_ERROR {
            return Ok(true);
        }
        match last_error() {
            winsock::WSAEWOULDBLOCK => {}
            error => return Err(error_number(error as u32)),
        }
        let late = Arc::new(Late {
            place: place.clone(),
            bytes: bytes.to_vec(),
            to,
        });
        let buffer = WSABUF {
            len: late.bytes.len() as u32,
            buf: late.bytes.as_ptr().cast_mut(),
        };
        let (at, length) = late.to.as_ref().map_or((std::ptr::null(), 0), Address::at);
        self.busy
            .start(
                &late,
                |late, _, _| late.place.went(),
                // SAFETY: what is under way keeps the bytes and the address.
                |socket, under| unsafe {
                    let error = WSASendTo(
                        socket as SOCKET,
                        &buffer,
                        1,
                        std::ptr::null_mut(),
                        0,
                        at,
                        length,
                        under,
                        None,
                    );
                    i32::from(error == 0)
                },
            )
            .map_err(number_of)?;
        Ok(false)
    }

    pub(super) fn receive(&self, to: &mut [u8]) -> Result<Option<(usize, SocketAddr)>, i32> {
        let socket = self.socket()?;
        // SAFETY: zeros are no address.
        let mut from: SOCKADDR_STORAGE = unsafe { std::mem::zeroed() };
        let mut length = size_of_val(&from) as i32;
        // SAFETY: both are as large as is said.
        let count = unsafe {
            recvfrom(
                socket,
                to.as_mut_ptr(),
                to.len() as i32,
                0,
                (&raw mut from).cast(),
                &mut length,
            )
        };
        if count == SOCKET_ERROR {
            return match last_error() {
                winsock::WSAEWOULDBLOCK => Ok(None),
                // That is how it says that nobody was there.
                winsock::WSAECONNRESET => Err(error_number(winsock::WSAECONNREFUSED as u32)),
                error => Err(error_number(error as u32)),
            };
        }
        let from = sockets::address(&from).ok_or(super::GONE)?;
        Ok(Some((count as usize, from)))
    }

    /// Has [`Place::stirred`] called once something is there, which stays there.
    pub(super) fn watch(&self, place: &Arc<Place>) -> Result<(), i32> {
        self.busy
            .start(
                place,
                |place, _, _| place.stirred(),
                |socket, under| {
                    let nowhere = WSABUF {
                        len: 0,
                        buf: std::ptr::null_mut(),
                    };
                    let mut flags = MSG_PEEK as u32;
                    // SAFETY: the list is read during the call, and what is under way is the
                    // pool's.
                    let error = unsafe {
                        WSARecv(
                            socket as SOCKET,
                            &nowhere,
                            1,
                            std::ptr::null_mut(),
                            &mut flags,
                            under,
                            None,
                        )
                    };
                    i32::from(error == 0)
                },
            )
            .map_err(number_of)
    }

    pub(super) fn set(&self, setting: Setting) {
        if let (Ok(socket), Setting::Whole(whole)) = (self.socket(), setting) {
            let whole = u32::from(whole);
            sockets::set(socket, IPPROTO_IP, IP_DONTFRAGMENT, &whole);
            if self.ipv6 {
                sockets::set(socket, IPPROTO_IPV6, IPV6_DONTFRAG, &whole);
            }
        }
    }

    /// The port is free from here on.
    pub(super) fn abandon(&self) {
        self.busy.abandon();
    }

    pub(super) fn close(&self) {
        self.busy.close();
    }
}
