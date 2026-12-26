//! A socket of Windows for datagrams, which a guest process made, or one at localhost, which a program
//! outside this process's container may have for it.

use super::{anyone, reaching, take_address, Network, Place, Setting, Wanted, Way, ROOM};
use crate::links::host::Busy;
use crate::links::sockets::{self, error_number, last, last_error, number_of, Address};
use crate::links::Group;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::{
    self as winsock, connect, ioctlsocket, recvfrom, sendto, WSAIoctl, WSARecv, WSASendTo, FIONBIO,
    IN6_ADDR, IN6_ADDR_0, IN_ADDR, IN_ADDR_0, IPPROTO_IP, IPPROTO_IPV6, IPV6_ADD_MEMBERSHIP,
    IPV6_DONTFRAG, IPV6_DROP_MEMBERSHIP, IPV6_MREQ, IPV6_MULTICAST_HOPS, IPV6_MULTICAST_IF,
    IPV6_MULTICAST_LOOP, IPV6_V6ONLY, IP_ADD_MEMBERSHIP, IP_DONTFRAGMENT, IP_DROP_MEMBERSHIP,
    IP_MREQ, IP_MULTICAST_IF, IP_MULTICAST_LOOP, IP_MULTICAST_TTL, IP_RECEIVE_BROADCAST, MSG_PEEK,
    SIO_UDP_CONNRESET, SOCKADDR_STORAGE, SOCKET, SOCKET_ERROR, SOL_SOCKET, SO_BROADCAST, SO_RCVBUF,
    WSABUF,
};

#[path = "relayed.mingw.rs"]
mod relayed;

/// Windows lets no socket have the address of a group: the one at an address of the network is the
/// member.
pub(super) const GROUPS_APART: bool = false;

/// The addresses at which what is sent to many at once is heard, beside those of the networks.
/// Those hear it here.
pub(super) fn hears(_: &[Network], _: u16) -> Vec<SocketAddr> {
    Vec::new()
}

pub(super) struct Socket {
    busy: Busy,
    ipv6: bool,
    /// What it has when `busy` is a pipe to whoever has the socket.
    relayed: Option<relayed::Relayed>,
}

/// A datagram the host had no room for when it was sent.
struct Late {
    place: Arc<Place>,
    bytes: Vec<u8>,
    to: Option<Address>,
}

/// Whether the host's error is its report that a datagram's time to live ended on the way.
fn expired(error: i32) -> bool {
    #[cfg(test)]
    let error = super::tests::reported(error);
    error == winsock::WSAENETRESET
}

/// A network by its number, where the host wants an IPv4 address of it: one that begins with 0.
fn by_number(network: u32) -> u32 {
    network.to_be()
}

fn v4(address: u32) -> IN_ADDR {
    IN_ADDR {
        S_un: IN_ADDR_0 { S_addr: address },
    }
}

impl Socket {
    pub(super) fn new(
        socket: usize,
        at: SocketAddr,
        wanted: Wanted,
    ) -> Result<(Self, SocketAddr, bool), i32> {
        let ipv6 = at.is_ipv6();
        sockets::ready();
        // SAFETY: the caller gives the socket away.
        let busy = unsafe { Busy::new(socket as HANDLE, sockets::close_socket) };
        let busy = busy.map_err(number_of)?;
        if ipv6 {
            let alone = u32::from(wanted.ipv6_alone);
            sockets::set(socket, IPPROTO_IPV6, IPV6_V6ONLY, &alone);
        }
        let how = wanted.how();
        let nobody_has_all = take_address(at, wanted, |at| sockets::own(socket, at, how))?;
        let this = Self::ready(busy, socket, ipv6)?;
        let here = sockets::here(socket).ok_or_else(last)?;
        Ok((this, here, nobody_has_all))
    }

    /// `socket`, which `busy` has, with all that one of these is to have.
    fn ready(busy: Busy, socket: SOCKET, ipv6: bool) -> Result<Self, i32> {
        sockets::set(socket, SOL_SOCKET, SO_RCVBUF, &ROOM);
        let mut at_once = 1;
        // SAFETY: a word of this function's.
        if unsafe { ioctlsocket(socket, FIONBIO, &mut at_once) } != 0 {
            return Err(last());
        }
        Self::hears_refusals(socket, false);
        Ok(Self {
            busy,
            ipv6,
            relayed: None,
        })
    }

    /// The one at `at`, an address of localhost, that `way` leads to.
    pub(super) fn at_localhost(way: Way, at: SocketAddr) -> Result<Self, i32> {
        let ipv6 = at.is_ipv6();
        match way {
            Way::Socket(socket) => {
                // SAFETY: the caller gives the socket away.
                let busy = unsafe { Busy::new(socket as HANDLE, sockets::close_socket) };
                Self::ready(busy.map_err(number_of)?, socket, ipv6)
            }
            Way::Relay(pipe) => {
                let made = relayed::Relayed::new(pipe as HANDLE, at);
                let (busy, relayed) = made.map_err(number_of)?;
                Ok(Self {
                    busy,
                    ipv6,
                    relayed: Some(relayed),
                })
            }
        }
    }

    /// Whether this one hears what is sent to a whole network of IPv4. Every socket at an address
    /// on that network does otherwise.
    pub(super) fn hears_all(&self, hears: bool) {
        // A socket that is closed hears nothing.
        let _ = self.with(|socket| {
            sockets::set(socket, IPPROTO_IP, IP_RECEIVE_BROADCAST, &u32::from(hears));
            Ok(())
        });
    }

    /// Calls `what` with the socket, while it is open and this process's own.
    fn with<T>(&self, what: impl FnOnce(SOCKET) -> Result<T, i32>) -> Result<T, i32> {
        if self.relayed.is_some() {
            return Err(super::GONE);
        }
        (self.busy)
            .with(|socket| what(socket as SOCKET))
            .unwrap_or(Err(super::GONE))
    }

    /// Where a datagram for `to` goes, as the host's calls take it.
    fn address(&self, to: SocketAddr) -> Address {
        Address::of(reaching(self.ipv6, to))
    }

    /// Whether the host says when nobody is at the port something was sent to. Only a socket
    /// with one other side is told so, as it can only be about that one.
    fn hears_refusals(socket: SOCKET, hears: bool) {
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
        if let Some(relayed) = &self.relayed {
            return Ok(relayed.peer(to));
        }
        // The address of nobody takes the other side away.
        let address = self.address(to.unwrap_or_else(|| anyone(self.ipv6, 0)));
        let (at, length) = address.at();
        self.with(|socket| {
            // SAFETY: an address as long as is said.
            if unsafe { connect(socket, at, length) } != 0 && to.is_some() {
                return Err(last());
            }
            Self::hears_refusals(socket, to.is_some());
            sockets::here(socket).ok_or_else(last)
        })
    }

    /// Whether it went at once. If not, [`Place::went`] is called once it has.
    pub(super) fn send(
        &self,
        place: &Arc<Place>,
        to: Option<SocketAddr>,
        bytes: &[u8],
    ) -> Result<bool, i32> {
        if let Some(relayed) = &self.relayed {
            return relayed.send(&self.busy, place, to, bytes);
        }
        let to = to.map(|to| self.address(to));
        let (at, length) = to.as_ref().map_or((std::ptr::null(), 0), Address::at);
        let sent = self.with(|socket| {
            // SAFETY: the bytes and the address are read during the call.
            match unsafe { sendto(socket, bytes.as_ptr(), bytes.len() as i32, 0, at, length) } {
                SOCKET_ERROR => match last_error() {
                    winsock::WSAEWOULDBLOCK => Ok(false),
                    error => Err(error_number(error as u32)),
                },
                _ => Ok(true),
            }
        })?;
        if sent {
            return Ok(true);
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
        if let Some(relayed) = &self.relayed {
            return relayed.receive(&self.busy, to);
        }
        // SAFETY: zeros are no address.
        let mut from: SOCKADDR_STORAGE = unsafe { std::mem::zeroed() };
        let came = self.with(|socket| loop {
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
            if count != SOCKET_ERROR {
                return Ok(Some(count));
            }
            return match last_error() {
                winsock::WSAEWOULDBLOCK => Ok(None),
                // Linux keeps this from a program, which may ask for it with IP_RECVERR only. The
                // report is taken with this, and what comes after it is looked at.
                error if expired(error) => continue,
                // That is how it says that nobody was there, once for each datagram nobody took.
                // In a burst it leaves some out, where Linux would tell of each: of 3000 datagrams
                // sent without a pause to the computer's own address it told nothing of 68 to 71,
                // the first of them after 112 to 158, and of 5100 sent at least 2 ms apart it told
                // of all. The guest does not hear of those, as nothing here can know of them.
                winsock::WSAECONNRESET => Err(error_number(winsock::WSAECONNREFUSED as u32)),
                error => Err(error_number(error as u32)),
            };
        })?;
        let Some(count) = came else { return Ok(None) };
        let from = sockets::address(&from).ok_or(super::GONE)?;
        Ok(Some((count as usize, from)))
    }

    /// Has [`Place::stirred`] called once something is there, which stays there. False when the
    /// host does not begin to wait, because it has a report to give first: that nobody was there,
    /// or that a datagram's time to live ended. It gives that to whoever takes the next datagram
    /// too, so it is not told here.
    pub(super) fn watch(&self, place: &Arc<Place>) -> Result<bool, i32> {
        if let Some(relayed) = &self.relayed {
            return relayed.watch(&self.busy, place);
        }
        let begun = self
            .busy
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
            .map(|()| true);
        begun.or_else(|error| match error.raw_os_error() {
            Some(error) if expired(error) || error == winsock::WSAECONNRESET => Ok(false),
            _ => Err(number_of(error)),
        })
    }

    pub(super) fn set(&self, setting: Setting) {
        // A socket that is closed has nothing left to set, and one at localhost for this process has
        // nothing that a setting is about.
        let _ = self.with(|socket| {
            match setting {
                Setting::Whole(whole) => {
                    let whole = u32::from(whole);
                    sockets::set(socket, IPPROTO_IP, IP_DONTFRAGMENT, &whole);
                    if self.ipv6 {
                        sockets::set(socket, IPPROTO_IPV6, IPV6_DONTFRAG, &whole);
                    }
                }
                Setting::Broadcast(may) => {
                    sockets::set(socket, SOL_SOCKET, SO_BROADCAST, &u32::from(may));
                }
                Setting::Group(to) => Self::send_to_groups(socket, to),
                Setting::NoDelay(_) | Setting::KeepAlive(_) | Setting::Reset => {}
            }
            Ok(())
        });
    }

    fn send_to_groups(socket: SOCKET, to: Group) {
        let (hops, here) = (u32::from(to.hops), u32::from(to.here));
        if to.ipv6 {
            sockets::set(socket, IPPROTO_IPV6, IPV6_MULTICAST_IF, &to.network);
            sockets::set(socket, IPPROTO_IPV6, IPV6_MULTICAST_HOPS, &hops);
            sockets::set(socket, IPPROTO_IPV6, IPV6_MULTICAST_LOOP, &here);
        } else {
            sockets::set(socket, IPPROTO_IP, IP_MULTICAST_IF, &by_number(to.network));
            sockets::set(socket, IPPROTO_IP, IP_MULTICAST_TTL, &hops);
            sockets::set(socket, IPPROTO_IP, IP_MULTICAST_LOOP, &here);
        }
    }

    pub(super) fn group(&self, group: IpAddr, network: u32, join: bool) -> Result<(), i32> {
        self.with(|socket| Self::member(socket, group, network, join))
    }

    fn member(socket: SOCKET, group: IpAddr, network: u32, join: bool) -> Result<(), i32> {
        let done = match group {
            IpAddr::V4(group) => {
                let about = IP_MREQ {
                    imr_multiaddr: v4(u32::from_ne_bytes(group.octets())),
                    imr_interface: v4(by_number(network)),
                };
                let which = if join {
                    IP_ADD_MEMBERSHIP
                } else {
                    IP_DROP_MEMBERSHIP
                };
                sockets::set(socket, IPPROTO_IP, which, &about)
            }
            IpAddr::V6(group) => {
                let about = IPV6_MREQ {
                    ipv6mr_multiaddr: IN6_ADDR {
                        u: IN6_ADDR_0 {
                            Byte: group.octets(),
                        },
                    },
                    ipv6mr_interface: network,
                };
                let which = if join {
                    IPV6_ADD_MEMBERSHIP
                } else {
                    IPV6_DROP_MEMBERSHIP
                };
                sockets::set(socket, IPPROTO_IPV6, which, &about)
            }
        };
        if done {
            Ok(())
        } else {
            Err(last())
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
