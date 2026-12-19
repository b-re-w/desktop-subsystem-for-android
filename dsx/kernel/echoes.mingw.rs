//! Echo requests through Windows' ICMP functions, with a handle that a guest process opened.
//!
//! Each request has an event that Windows sets when its answer came or it gave up, and the
//! thread pool waits for that event: nothing here waits or looks again.

use super::{Answer, Asker, Came, Request, What, GONE, OPTIONS};
use crate::links::sockets::error_number;
use std::ffi::c_void;
use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_IO_PENDING, HANDLE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    Icmp6ParseReplies, Icmp6SendEcho2, IcmpCloseHandle, IcmpParseReplies, IcmpSendEcho2,
    ICMPV6_ECHO_REPLY_LH, ICMP_ECHO_REPLY, IP_DEST_ADDR_UNREACHABLE, IP_DEST_NET_UNREACHABLE,
    IP_DEST_PORT_UNREACHABLE, IP_DEST_PROHIBITED, IP_DEST_SCOPE_MISMATCH, IP_DEST_UNREACHABLE,
    IP_FLAG_DF, IP_OPTION_INFORMATION, IP_PACKET_TOO_BIG, IP_PARAM_PROBLEM, IP_SOURCE_QUENCH,
    IP_SUCCESS, IP_TTL_EXPIRED_REASSEM, IP_TTL_EXPIRED_TRANSIT,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET6, IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN6};
use windows_sys::Win32::System::Threading::{
    CloseThreadpoolWait, CreateEventW, CreateThreadpoolWait, SetThreadpoolWait,
    PTP_CALLBACK_INSTANCE, PTP_WAIT,
};

/// How long Windows waits for an answer, in milliseconds. A ping socket of the kernel's takes an
/// answer whenever it comes, so a request waits until its socket is closed, which ends it: this
/// is only the most that Windows' 32-bit count of milliseconds holds as a time (about 24 days),
/// below `INFINITE`, which its ICMP functions do not take.
const LONGEST_WAIT: u32 = i32::MAX as u32;

/// The kernel's error numbers for a network or a computer that cannot be reached.
const NETWORK_UNREACHABLE: i32 = 101;
const HOST_UNREACHABLE: i32 = 113;
/// The kernel's error number for a message too long to send (`EMSGSIZE`).
const TOO_LONG: i32 = 90;

pub(super) struct Handle {
    /// Gone once closed. Held while a request is being given to Windows.
    handle: Mutex<Option<usize>>,
    ipv6: bool,
}

/// A request that waits for its answer. Windows writes the answer into `reply`, so it stays
/// where it is until the event is set.
struct Waiting {
    answer: Answer,
    event: HANDLE,
    reply: Vec<u8>,
    request: Request,
    length: usize,
}

/// Room for one answer: the answer's own head, the bytes, and what Windows says it needs more
/// (an error's eight bytes, and the state of the call), and the options of IPv4 it came with.
fn answer_room(ipv6: bool, length: usize) -> usize {
    let head = if ipv6 {
        size_of::<ICMPV6_ECHO_REPLY_LH>()
    } else {
        size_of::<ICMP_ECHO_REPLY>()
    };
    head + length + 8 + 2 * size_of::<usize>() + OPTIONS
}

fn v6(to: SocketAddr) -> SOCKADDR_IN6 {
    // SAFETY: zeros are an address of nobody, which this fills.
    let mut address: SOCKADDR_IN6 = unsafe { std::mem::zeroed() };
    address.sin6_family = AF_INET6;
    if let SocketAddr::V6(to) = to {
        address.sin6_addr = IN6_ADDR {
            u: IN6_ADDR_0 {
                Byte: to.ip().octets(),
            },
        };
        address.Anonymous.sin6_scope_id = to.scope_id();
    }
    address
}

impl Handle {
    pub(super) fn new(handle: usize, ipv6: bool) -> Result<Self, i32> {
        Ok(Self {
            handle: Mutex::new(Some(handle)),
            ipv6,
        })
    }

    /// Sends the request, which waits for its answer with `answer`.
    fn ask(&self, request: &Request, bytes: &[u8], answer: Answer) -> Result<(), i32> {
        let length = bytes.len();
        // SAFETY: the call takes values only. The event is reset by hand, so it stays set for
        // the wait that is set after the request went.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            // SAFETY: the call only answers.
            return Err(error_number(unsafe { GetLastError() }));
        }
        let waiting = Box::into_raw(Box::new(Waiting {
            answer,
            event,
            reply: vec![0; answer_room(self.ipv6, length)],
            request: *request,
            length,
        }));
        // The wait is made first, so a request that Windows has always has one.
        // SAFETY: the callback takes the request back once, when the event is set.
        let wait =
            unsafe { CreateThreadpoolWait(Some(answered), waiting.cast(), std::ptr::null()) };
        let given = match wait {
            0 => Err(error_number(unsafe { GetLastError() })),
            wait => self.give(waiting, bytes).inspect_err(|_| {
                // SAFETY: the wait was never set, so its callback never runs.
                unsafe { CloseThreadpoolWait(wait) };
            }),
        };
        if let Err(error) = given {
            // SAFETY: Windows did not take the request, so nothing else has it. Its answer is
            // nothing, which gives its room back.
            let waiting = unsafe { Box::from_raw(waiting) };
            // SAFETY: the event is this request's own.
            unsafe { CloseHandle(waiting.event) };
            return Err(error);
        }
        // Windows has the request: the answer is the thread pool's to take from here on, also
        // one that came at once, as the event is set then too.
        // SAFETY: the wait and the event are this request's own.
        unsafe { SetThreadpoolWait(wait, event, std::ptr::null()) };
        Ok(())
    }

    /// Gives Windows the request.
    fn give(&self, waiting: *mut Waiting, bytes: &[u8]) -> Result<(), i32> {
        let handle = self.handle.lock().unwrap_or_else(|held| held.into_inner());
        let handle = handle.ok_or(GONE)? as HANDLE;
        // SAFETY: the request is this function's until Windows took it.
        let (event, answer, request) = unsafe {
            let it = &mut *waiting;
            (it.event, it.reply.as_mut_ptr(), it.request)
        };
        let room = answer_room(self.ipv6, bytes.len()) as u32;
        // Windows reads the options before the call returns. IPv6 has none for an echo request.
        let mut carried = request.options;
        let carried_length = match request.to {
            SocketAddr::V4(_) => request.options_length.min(OPTIONS) as u8,
            SocketAddr::V6(_) => 0,
        };
        let options = IP_OPTION_INFORMATION {
            Ttl: request.hops,
            Tos: request.tos,
            Flags: if request.whole { IP_FLAG_DF as u8 } else { 0 },
            OptionsSize: carried_length,
            OptionsData: match carried_length {
                0 => std::ptr::null_mut(),
                _ => carried.as_mut_ptr(),
            },
        };
        let length = u16::try_from(bytes.len()).map_err(|_| TOO_LONG)?;
        // SAFETY: the answer's room stays where it is until the event is set, which the thread
        // pool waits for; the rest is read before the call returns.
        let sent = unsafe {
            match request.to.ip() {
                IpAddr::V6(_) => {
                    let from = v6((Ipv6Addr::UNSPECIFIED, 0).into());
                    let to = v6(request.to);
                    Icmp6SendEcho2(
                        handle,
                        event,
                        None,
                        std::ptr::null(),
                        &from,
                        &to,
                        bytes.as_ptr().cast(),
                        length,
                        &options,
                        answer.cast(),
                        room,
                        LONGEST_WAIT,
                    )
                }
                IpAddr::V4(to) => IcmpSendEcho2(
                    handle,
                    event,
                    None,
                    std::ptr::null(),
                    u32::from_ne_bytes(to.octets()),
                    bytes.as_ptr().cast(),
                    length,
                    &options,
                    answer.cast(),
                    room,
                    LONGEST_WAIT,
                ),
            }
        };
        // SAFETY: the call only answers.
        let error = unsafe { GetLastError() };
        if sent == 0 && error != ERROR_IO_PENDING {
            return Err(refused(error));
        }
        Ok(())
    }

    fn shut(&self) {
        let handle = self
            .handle
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .take();
        if let Some(handle) = handle {
            // SAFETY: this value's own, open, and nobody gives Windows a request with it any
            // more. Requests that wait for an answer end with it, and their events are set.
            unsafe { IcmpCloseHandle(handle as HANDLE) };
        }
    }
}

impl Asker for Handle {
    fn room(&self, length: usize) -> usize {
        answer_room(self.ipv6, length)
    }

    fn send(&self, request: &Request, bytes: &[u8], answer: Answer) -> Result<(), i32> {
        self.ask(request, bytes, answer)
    }

    fn close(&self) {
        self.shut();
    }
}

/// Why Windows did not take a request, as the kernel numbers it.
fn refused(error: u32) -> i32 {
    match error {
        IP_DEST_NET_UNREACHABLE => NETWORK_UNREACHABLE,
        IP_DEST_ADDR_UNREACHABLE | IP_DEST_UNREACHABLE => HOST_UNREACHABLE,
        error => error_number(error),
    }
}

unsafe extern "system" fn answered(
    _: PTP_CALLBACK_INSTANCE,
    waiting: *mut c_void,
    wait: PTP_WAIT,
    _: u32,
) {
    // SAFETY: the wait is this request's own, and is not set again.
    unsafe {
        CloseThreadpoolWait(wait);
        take(waiting.cast());
    }
}

/// Takes the answer of a request whose event was set.
///
/// # Safety
/// `waiting` is a request that Windows is done with, and nothing else has it.
unsafe fn take(waiting: *mut Waiting) {
    // SAFETY: as the caller says.
    let mut waiting = unsafe { Box::from_raw(waiting) };
    // SAFETY: the event is this request's own.
    unsafe { CloseHandle(waiting.event) };
    let came = read(&mut waiting);
    waiting.answer.give(came);
}

/// What came back, if anything did before Windows gave up.
fn read(waiting: &mut Waiting) -> Option<Came> {
    let request = waiting.request;
    let room = waiting.reply.len() as u32;
    let answer = waiting.reply.as_mut_ptr();
    match request.to {
        SocketAddr::V6(to) => {
            // SAFETY: Windows wrote the answer into the room, which is long enough for it.
            let (count, reply) = unsafe {
                let count = Icmp6ParseReplies(answer.cast(), room);
                (
                    count,
                    answer.cast::<ICMPV6_ECHO_REPLY_LH>().read_unaligned(),
                )
            };
            if count == 0 {
                return None;
            }
            let from = reply.Address;
            let words = from.sin6_addr;
            let mut octets = [0; 16];
            for (pair, word) in octets.chunks_exact_mut(2).zip(words) {
                pair.copy_from_slice(&word.to_ne_bytes());
            }
            let scope = from.sin6_scope_id;
            let from = SocketAddr::new(Ipv6Addr::from(octets).into(), 0);
            let from = match from {
                SocketAddr::V6(mut it) => {
                    it.set_scope_id(scope);
                    it.into()
                }
                it => it,
            };
            let what = what_v6(reply.Status)?;
            let at = size_of::<ICMPV6_ECHO_REPLY_LH>();
            // The bytes of an answer come after its head, as many as were sent.
            let bytes = match what {
                What::Reply => waiting.reply[at..at + waiting.length].to_vec(),
                What::Error { .. } => Vec::new(),
            };
            Some(Came {
                from,
                to: SocketAddr::V6(to),
                sequence: request.sequence,
                // Windows does not say how many hops an answer of IPv6 had left: its answer
                // (ICMPV6_ECHO_REPLY_LH) has the address, the status and the time alone, and
                // Icmp6ParseReplies says only how many answers there are. The other way to
                // see an answer's header is a raw socket for ICMPv6, which Windows gives to
                // administrators only; the guest's processes run with a token without
                // privileges in a container.
                hops: 0,
                options: Vec::new(),
                what,
                bytes,
            })
        }
        SocketAddr::V4(_) => {
            // SAFETY: as above.
            let (count, reply) = unsafe {
                let count = IcmpParseReplies(answer.cast(), room);
                (count, answer.cast::<ICMP_ECHO_REPLY>().read_unaligned())
            };
            if count == 0 {
                return None;
            }
            came_v4(&reply, &waiting.reply, &request)
        }
    }
}

/// What came back for `request`, from the answer of IPv4 that Windows wrote at the start of
/// `room`, whose pointers point into it.
fn came_v4(reply: &ICMP_ECHO_REPLY, room: &[u8], request: &Request) -> Option<Came> {
    let SocketAddr::V4(to) = request.to else {
        return None;
    };
    let what = what_v4(reply.Status)?;
    // Windows puts what came after the answer's head in the room, and says where.
    let within = |at: *const u8, length: usize| {
        let at = (at as usize).wrapping_sub(room.as_ptr() as usize);
        (room.get(at..at.wrapping_add(length)))
            .map(<[u8]>::to_vec)
            .unwrap_or_default()
    };
    let options = match reply.Options.OptionsData.is_null() {
        true => Vec::new(),
        false => within(
            reply.Options.OptionsData,
            usize::from(reply.Options.OptionsSize).min(OPTIONS),
        ),
    };
    let bytes = match what {
        What::Reply => within(reply.Data.cast(), usize::from(reply.DataSize)),
        What::Error { .. } => Vec::new(),
    };
    Some(Came {
        from: (Ipv4Addr::from(reply.Address.to_ne_bytes()), 0).into(),
        to: SocketAddr::V4(to),
        sequence: request.sequence,
        hops: reply.Options.Ttl,
        options,
        what,
        bytes,
    })
}

/// What an answer of IPv4 says, as ICMP numbers it. `None`: nothing came.
fn what_v4(status: u32) -> Option<What> {
    let error = |kind, code| {
        Some(What::Error {
            kind,
            code,
            info: 0,
        })
    };
    match status {
        IP_SUCCESS => Some(What::Reply),
        IP_DEST_NET_UNREACHABLE => error(3, 0),
        IP_DEST_ADDR_UNREACHABLE | IP_DEST_UNREACHABLE => error(3, 1),
        IP_DEST_PROHIBITED => error(3, 2),
        IP_DEST_PORT_UNREACHABLE => error(3, 3),
        IP_PACKET_TOO_BIG => error(3, 4),
        IP_SOURCE_QUENCH => error(4, 0),
        IP_TTL_EXPIRED_TRANSIT => error(11, 0),
        IP_TTL_EXPIRED_REASSEM => error(11, 1),
        IP_PARAM_PROBLEM => error(12, 0),
        _ => None,
    }
}

/// What an answer of IPv6 says, as ICMPv6 numbers it. `None`: nothing came.
fn what_v6(status: u32) -> Option<What> {
    let error = |kind, code| {
        Some(What::Error {
            kind,
            code,
            info: 0,
        })
    };
    match status {
        IP_SUCCESS => Some(What::Reply),
        IP_DEST_NET_UNREACHABLE => error(1, 0),
        IP_DEST_PROHIBITED => error(1, 1),
        IP_DEST_SCOPE_MISMATCH => error(1, 2),
        IP_DEST_ADDR_UNREACHABLE | IP_DEST_UNREACHABLE => error(1, 3),
        IP_DEST_PORT_UNREACHABLE => error(1, 4),
        IP_PACKET_TOO_BIG => error(2, 0),
        IP_TTL_EXPIRED_TRANSIT => error(3, 0),
        IP_TTL_EXPIRED_REASSEM => error(3, 1),
        IP_PARAM_PROBLEM => error(4, 0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::echoes::OPTIONS;

    #[test]
    fn fr28_the_options_an_answer_of_ipv4_came_with_are_read_from_where_windows_says() {
        // An answer as Windows writes it: its head, then the bytes, then the options, with
        // the head pointing at both.
        let head = size_of::<ICMP_ECHO_REPLY>();
        let mut room = vec![0u8; head + 5 + OPTIONS];
        room[head..head + 5].copy_from_slice(b"where");
        let route = [7, 11, 12, 10, 0, 0, 1, 10, 0, 0, 2];
        room[head + 5..head + 5 + route.len()].copy_from_slice(&route);
        // SAFETY: zeros are an answer of nobody, which this fills.
        let mut reply: ICMP_ECHO_REPLY = unsafe { std::mem::zeroed() };
        reply.Address = u32::from_ne_bytes([10, 0, 0, 2]);
        reply.Status = IP_SUCCESS;
        reply.DataSize = 5;
        reply.Data = room[head..].as_ptr().cast_mut().cast();
        reply.Options.Ttl = 63;
        reply.Options.OptionsSize = route.len() as u8;
        reply.Options.OptionsData = room[head + 5..].as_ptr().cast_mut();
        let request = Request {
            to: (Ipv4Addr::new(10, 0, 0, 2), 0).into(),
            sequence: 9,
            hops: 64,
            tos: 0,
            whole: false,
            options: [0; OPTIONS],
            options_length: 0,
            room: 4096,
        };
        let came = came_v4(&reply, &room, &request).unwrap();
        assert_eq!(came.what, What::Reply);
        assert_eq!(came.bytes, b"where");
        assert_eq!(came.options, route);
        assert_eq!((came.hops, came.sequence), (63, 9));
        assert_eq!(came.from, SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2), 0)));

        // An answer without options has none.
        reply.Options.OptionsData = std::ptr::null_mut();
        reply.Options.OptionsSize = 0;
        assert!(came_v4(&reply, &room, &request).unwrap().options.is_empty());
    }
}
