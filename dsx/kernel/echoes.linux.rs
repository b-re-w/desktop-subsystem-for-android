//! Echo requests through a ping socket of Linux, which the program's own guest process made.
//!
//! Linux gives a program without privileges a socket for echo requests of ICMP (`SOCK_DGRAM`
//! with `IPPROTO_ICMP` or `IPPROTO_ICMPV6`), as far as the host lets its group have one
//! (`net.ipv4.ping_group_range`). Unlike Windows' handle for echo requests, such a socket can be
//! handed to another process: so the guest process makes it ([`serve`]), and the kernel's process
//! sends with its own descriptor of it and takes what comes back ([`asker`]). Linux fills in the
//! request's identifier and its checksum, and gives the socket only the answers to its own.
//!
//! What came back is matched with its request by the request's number. Errors that another
//! computer told of come in the socket's queue of errors (`IP_RECVERR`), with the request they
//! are about. The loop says when either queue has something: nothing waits or looks again here.

use super::{Answer, Asker, Came, Request, What, GONE, OPTIONS};
use crate::links::host::{checked, Busy, Watch};
use crate::links::sockets::{self, number_of, Address};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::os::fd::RawFd;
use std::sync::{Arc, Mutex, MutexGuard};

/// The kernel's error number for a request of the other kind of address (`EINVAL`).
const INVALID: i32 = 22;
/// How long an echo request's header is.
const HEADER: usize = 8;
/// The most bytes a datagram of ICMP carries.
const LONGEST: usize = 65536;
/// Linux's `IP_PMTUDISC_*`: a request goes whole or not at all, or may go in pieces.
const WHOLE: libc::c_int = 2;
const IN_PIECES: libc::c_int = 0;
/// Linux's numbers that it does not name for every C library: an error's details of IPv6, and
/// the hops an answer of IPv6 had left.
const IPV6_RECVERR: libc::c_int = 25;
const IPV6_HOPLIMIT: libc::c_int = 52;
/// Where an error came from (`SO_EE_ORIGIN_*`): this computer, or another one by ICMP.
const FROM_HERE: u8 = 1;
const FROM_ICMP: u8 = 2;
const FROM_ICMP6: u8 = 3;

/// The requests that wait for what comes back, by their numbers, with where each went. `None`
/// once the socket is closed.
type Waiting = Option<HashMap<u16, VecDeque<(Answer, SocketAddr)>>>;

struct Ping {
    busy: Busy,
    ipv6: bool,
    waiting: Mutex<Waiting>,
}

impl Ping {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// The request numbered `sequence` that waited longest, with where it went.
    fn answered(&self, sequence: u16) -> Option<(Answer, SocketAddr)> {
        let mut waiting = self.waiting();
        let all = waiting.as_mut()?;
        let found = all.get_mut(&sequence)?.pop_front();
        if all.get(&sequence).is_some_and(VecDeque::is_empty) {
            all.remove(&sequence);
        }
        found
    }

    /// Takes everything that came, errors first.
    fn drain(&self, buffer: &mut [u8]) {
        for errors in [true, false] {
            loop {
                let got = self.busy.with(|socket| receive(socket, buffer, errors));
                let Some(Some(got)) = got else { break };
                let Some((sequence, came)) = got.read(buffer, self.ipv6, errors) else {
                    continue;
                };
                if let Some((answer, to)) = self.answered(sequence) {
                    answer.give(Some(Came { to, ..came }));
                }
            }
        }
    }

    fn close(&self) {
        self.busy.close();
        // Dropped unanswered: nothing came, and their room is given back.
        let waiting = self.waiting().take();
        drop(waiting);
    }
}

/// Has the loop say when something came, as long as the socket is open.
fn listen(ping: &Arc<Ping>, watch: &Arc<Watch>) {
    let again = ping.clone();
    let watched = watch.clone();
    let _ = watch.when(
        false,
        Box::new(move |ready| {
            if ready {
                let mut buffer = vec![0; LONGEST];
                again.drain(&mut buffer);
                listen(&again, &watched);
            }
        }),
    );
}

/// What one call of `recvmsg` said: how many bytes, from whom, and the room for what Linux says
/// beside them.
struct Got {
    length: usize,
    from: Option<SocketAddr>,
    control: [u64; 32],
    control_length: usize,
}

fn receive(socket: RawFd, buffer: &mut [u8], errors: bool) -> Option<Got> {
    // SAFETY: zeros are no address.
    let mut from: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut control = [0u64; 32];
    let mut io = libc::iovec {
        iov_base: buffer.as_mut_ptr().cast(),
        iov_len: buffer.len(),
    };
    // SAFETY: a zeroed msghdr is valid; the fields set below point at this frame's own room.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_name = std::ptr::from_mut(&mut from).cast();
    message.msg_namelen = size_of_val(&from) as libc::socklen_t;
    message.msg_iov = &mut io;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = size_of_val(&control) as _;
    let flags = libc::MSG_DONTWAIT | if errors { libc::MSG_ERRQUEUE } else { 0 };
    // SAFETY: the message's room lives for the call.
    let length = checked(unsafe { libc::recvmsg(socket, &mut message, flags) }).ok()?;
    Some(Got {
        length: length.min(buffer.len()),
        from: sockets::address(&from),
        control,
        control_length: message.msg_controllen as usize,
    })
}

impl Got {
    /// The request's number and what came back for it, without where the request went. `None`
    /// for what is not an answer to a request of this socket's.
    fn read(&self, buffer: &[u8], ipv6: bool, error: bool) -> Option<(u16, Came)> {
        let packet = &buffer[..self.length];
        let sequence = u16::from_be_bytes(packet.get(6..8)?.try_into().ok()?);
        let mut hops = 0;
        let mut options = Vec::new();
        let mut what = What::Reply;
        let mut from = self.from;
        let mut said = None;
        self.each(|level, kind, data| match (level, kind) {
            (libc::IPPROTO_IP, libc::IP_TTL) | (libc::IPPROTO_IPV6, IPV6_HOPLIMIT) => {
                if let Some(word) = data.get(..4) {
                    hops = i32::from_ne_bytes(word.try_into().unwrap_or_default()) as u8;
                }
            }
            (libc::IPPROTO_IP, libc::IP_OPTIONS) => {
                options = data[..data.len().min(OPTIONS)].to_vec();
            }
            (libc::IPPROTO_IP, libc::IP_RECVERR) | (libc::IPPROTO_IPV6, IPV6_RECVERR) => {
                said = Some(data.to_vec());
            }
            _ => {}
        });
        if error {
            let said = said?;
            let (kind, code, info, offender) = error_of(&said, ipv6)?;
            what = What::Error { kind, code, info };
            from = offender.or(from);
        } else if packet.first() != Some(&What::reply_kind(ipv6)) {
            return None;
        }
        let bytes = match what {
            What::Reply => packet.get(HEADER..).unwrap_or_default().to_vec(),
            What::Error { .. } => Vec::new(),
        };
        let mut from = from?;
        from.set_port(0);
        Some((
            sequence,
            Came {
                from,
                to: from,
                sequence,
                hops,
                what,
                options,
                bytes,
            },
        ))
    }

    /// Calls `what` with each control message's level, kind and data.
    fn each(&self, mut what: impl FnMut(i32, i32, &[u8])) {
        let room = self.control.as_ptr().cast::<u8>();
        let length = self.control_length.min(size_of_val(&self.control));
        let header = size_of::<libc::cmsghdr>();
        let mut at = 0;
        while at + header <= length {
            // SAFETY: a header Linux wrote inside the room; it may lie at any eight bytes.
            let message = unsafe { room.add(at).cast::<libc::cmsghdr>().read_unaligned() };
            #[allow(
                clippy::unnecessary_cast,
                reason = "the length is a word of another size in other C libraries"
            )]
            let whole = message.cmsg_len as usize;
            if whole < header || at + whole > length {
                return;
            }
            // SAFETY: the data lies inside the room, as long as the header says.
            let data = unsafe { std::slice::from_raw_parts(room.add(at + header), whole - header) };
            what(message.cmsg_level, message.cmsg_type, data);
            at += whole.next_multiple_of(size_of::<usize>());
        }
    }
}

/// What an error that Linux keeps says, as ICMP numbers it: its kind, its code, what it says more,
/// and who told of it. `None` for an error of another kind.
fn error_of(said: &[u8], ipv6: bool) -> Option<(u8, u8, u32, Option<SocketAddr>)> {
    let size = size_of::<libc::sock_extended_err>();
    if said.len() < size {
        return None;
    }
    // SAFETY: as long as one, which may lie anywhere.
    let error = unsafe {
        said.as_ptr()
            .cast::<libc::sock_extended_err>()
            .read_unaligned()
    };
    // Who told of it follows the error, as Linux lays it out (`SO_EE_OFFENDER`).
    let offender = said.get(size..).and_then(|rest| {
        // SAFETY: zeros are no address, and at most its room is copied.
        let mut place: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let length = rest.len().min(size_of_val(&place));
        // SAFETY: both are as long as `length`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                rest.as_ptr(),
                std::ptr::from_mut(&mut place).cast::<u8>(),
                length,
            );
        }
        sockets::address(&place)
    });
    match error.ee_origin {
        FROM_ICMP | FROM_ICMP6 => Some((error.ee_type, error.ee_code, error.ee_info, offender)),
        // A request too long for this computer's own network, whose size it says.
        FROM_HERE if error.ee_errno == libc::EMSGSIZE as u32 => {
            let (kind, code) = if ipv6 { (2, 0) } else { (3, 4) };
            Some((kind, code, error.ee_info, None))
        }
        _ => None,
    }
}

/// The kernel's process's side of the echo requests sent with the ping socket `socket`, of IPv6
/// or of IPv4, which it takes over.
pub(super) fn asker(socket: usize, ipv6: bool) -> Result<Box<dyn Asker>, i32> {
    // SAFETY: the caller gives the socket away.
    let busy = unsafe { Busy::of(socket) }.map_err(number_of)?;
    busy.with(|socket| {
        let on: libc::c_int = 1;
        if ipv6 {
            sockets::set(socket, libc::IPPROTO_IPV6, IPV6_RECVERR, &on);
            sockets::set(socket, libc::IPPROTO_IPV6, libc::IPV6_RECVHOPLIMIT, &on);
        } else {
            sockets::set(socket, libc::IPPROTO_IP, libc::IP_RECVERR, &on);
            sockets::set(socket, libc::IPPROTO_IP, libc::IP_RECVTTL, &on);
            sockets::set(socket, libc::IPPROTO_IP, libc::IP_RECVOPTS, &on);
        }
    })
    .ok_or(GONE)?;
    let watch = busy.watch();
    let ping = Arc::new(Ping {
        busy,
        ipv6,
        waiting: Mutex::new(Some(HashMap::new())),
    });
    listen(&ping, &watch);
    Ok(Box::new(Asking(ping)))
}

/// The kernel's process's side of one ping socket.
struct Asking(Arc<Ping>);

impl Drop for Asking {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Has the socket send the next request as `request` says.
fn prepare(socket: RawFd, request: &Request) {
    let int = |value: u8| libc::c_int::from(value);
    // Hops of 0 are the socket's own.
    let hops = if request.hops == 0 {
        -1
    } else {
        int(request.hops)
    };
    match request.to {
        SocketAddr::V4(_) => {
            sockets::set(socket, libc::IPPROTO_IP, libc::IP_TTL, &hops);
            sockets::set(socket, libc::IPPROTO_IP, libc::IP_TOS, &int(request.tos));
            let how = if request.whole { WHOLE } else { IN_PIECES };
            sockets::set(socket, libc::IPPROTO_IP, libc::IP_MTU_DISCOVER, &how);
            let options = &request.options[..request.options_length.min(OPTIONS)];
            // SAFETY: the options are as long as is said.
            unsafe {
                libc::setsockopt(
                    socket,
                    libc::IPPROTO_IP,
                    libc::IP_OPTIONS,
                    options.as_ptr().cast(),
                    options.len() as libc::socklen_t,
                )
            };
        }
        SocketAddr::V6(_) => {
            sockets::set(socket, libc::IPPROTO_IPV6, libc::IPV6_UNICAST_HOPS, &hops);
            sockets::set(
                socket,
                libc::IPPROTO_IPV6,
                libc::IPV6_TCLASS,
                &int(request.tos),
            );
            let whole = libc::c_int::from(request.whole);
            sockets::set(socket, libc::IPPROTO_IPV6, libc::IPV6_DONTFRAG, &whole);
        }
    }
}

impl Asker for Asking {
    /// What the kernel's process keeps for a request while it waits: where its answer goes. Linux
    /// keeps nothing of a request once it went.
    fn room(&self, _: usize) -> usize {
        size_of::<(Answer, SocketAddr)>()
    }

    fn ended(&self) -> bool {
        self.0.busy.handle().is_none()
    }

    /// Sends the request, and returns once Linux found a way for it, or did not.
    fn send(&self, request: &Request, bytes: &[u8], answer: Answer) -> Result<(), i32> {
        let ping = &self.0;
        if request.to.is_ipv6() != ping.ipv6 {
            return Err(INVALID);
        }
        let kind = if ping.ipv6 { 128 } else { 8 };
        let mut packet = Vec::with_capacity(HEADER + bytes.len());
        // The identifier and the checksum are Linux's to fill in.
        packet.extend_from_slice(&[kind, 0, 0, 0, 0, 0]);
        packet.extend_from_slice(&request.sequence.to_be_bytes());
        packet.extend_from_slice(bytes);
        let to = SocketAddr::new(request.to.ip(), 0);
        let to = match (request.to, to) {
            (SocketAddr::V6(asked), SocketAddr::V6(mut to)) => {
                to.set_scope_id(asked.scope_id());
                SocketAddr::V6(to)
            }
            (_, to) => to,
        };
        // It waits before it goes, so an answer that comes at once finds it.
        ping.waiting()
            .as_mut()
            .ok_or(GONE)?
            .entry(request.sequence)
            .or_default()
            .push_back((answer, request.to));
        let address = Address::of(to);
        let sent = ping.busy.with(|socket| {
            prepare(socket, request);
            let (at, length) = address.at();
            // SAFETY: the packet and the address are read during the call.
            checked(unsafe {
                libc::sendto(
                    socket,
                    packet.as_ptr().cast(),
                    packet.len(),
                    libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                    at,
                    length,
                )
            })
        });
        let error = match sent {
            Some(Ok(_)) => return Ok(()),
            Some(Err(error)) => error,
            None => GONE,
        };
        // Nothing comes back for it, and its room is given back.
        let given_up = {
            let mut waiting = ping.waiting();
            let queue = waiting
                .as_mut()
                .and_then(|all| all.get_mut(&request.sequence));
            queue.and_then(VecDeque::pop_back)
        };
        drop(given_up);
        Err(error)
    }

    fn close(&self) {
        self.0.close();
    }
}

/// Makes a ping socket of this process's, for IPv6 or for IPv4, and returns it for the kernel's
/// process to take ([`asker`]). The caller closes it once the kernel's process has its own.
pub(super) fn serve(ipv6: bool) -> io::Result<usize> {
    let (family, protocol) = if ipv6 {
        (libc::AF_INET6, libc::IPPROTO_ICMPV6)
    } else {
        (libc::AF_INET, libc::IPPROTO_ICMP)
    };
    // SAFETY: plain values.
    let socket = unsafe { libc::socket(family, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, protocol) };
    if socket == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    /// What `recvmsg` says of an answer of IPv4: the packet, and the hops it had left.
    fn answer_of_ipv4(hops: i32) -> (Got, Vec<u8>) {
        let mut control = [0u64; 32];
        let header = size_of::<libc::cmsghdr>();
        let message = libc::cmsghdr {
            cmsg_len: (header + 4) as _,
            cmsg_level: libc::IPPROTO_IP,
            cmsg_type: libc::IP_TTL,
        };
        let room = control.as_mut_ptr().cast::<u8>();
        // SAFETY: the room is long enough for the header and the word.
        unsafe {
            room.cast::<libc::cmsghdr>().write_unaligned(message);
            room.add(header).cast::<i32>().write_unaligned(hops);
        }
        let mut packet = vec![0, 0, 0x12, 0x34, 0, 7, 0x02, 0x01];
        packet.extend_from_slice(b"where");
        let got = Got {
            length: packet.len(),
            from: Some((Ipv4Addr::new(10, 0, 0, 2), 0).into()),
            control,
            control_length: (header + 4).next_multiple_of(size_of::<usize>()),
        };
        (got, packet)
    }

    #[test]
    fn fr49_an_answer_of_a_ping_socket_reads_as_what_came_back() {
        let (got, packet) = answer_of_ipv4(63);
        let (sequence, came) = got.read(&packet, false, false).unwrap();
        assert_eq!(sequence, 0x0201);
        assert_eq!(came.what, What::Reply);
        assert_eq!(came.hops, 63);
        assert_eq!(came.bytes, b"where");
        assert_eq!(came.from, SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2), 0)));
        // An echo request that came is no answer.
        let mut request = packet.clone();
        request[0] = 8;
        assert!(got.read(&request, false, false).is_none());
    }

    #[test]
    fn fr49_an_error_another_computer_told_of_reads_as_icmp_numbers_it() {
        // SAFETY: zeros are an error of nobody, which this fills.
        let mut error: libc::sock_extended_err = unsafe { std::mem::zeroed() };
        error.ee_origin = FROM_ICMP;
        error.ee_type = 11;
        error.ee_code = 0;
        let mut said = vec![0u8; size_of_val(&error)];
        // SAFETY: as long as the error.
        unsafe {
            said.as_mut_ptr()
                .cast::<libc::sock_extended_err>()
                .write_unaligned(error)
        };
        let offender = Address::of((Ipv4Addr::new(192, 0, 2, 1), 0).into());
        let (at, length) = offender.at();
        // SAFETY: the address is as long as is said.
        said.extend_from_slice(unsafe { std::slice::from_raw_parts(at.cast(), length as usize) });
        let (kind, code, _, from) = error_of(&said, false).unwrap();
        assert_eq!((kind, code), (11, 0));
        assert_eq!(from, Some((Ipv4Addr::new(192, 0, 2, 1), 0).into()));
    }
}
