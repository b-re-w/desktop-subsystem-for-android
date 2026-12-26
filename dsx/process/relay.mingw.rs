//! Carries the datagrams of one of the guest's servers between the host's programs at localhost and the
//! kernel's process, which is in a container.
//!
//! Windows keeps the two apart: what comes over 127.0.0.1 and ::1 from a program outside a container does
//! not reach a socket that was made inside. One that is made outside and handed in would let the guest send
//! to every program of the host. So the socket stays here ([`run`]), and answers go only to those that
//! were heard from ([`Peers`]).
//!
//! One thread waits for both ways at once. Nothing more is taken from the host's socket while the kernel's
//! process has yet to take the last datagrams, so Windows keeps those that come meanwhile, as many as
//! it does for any socket.

use crate::beside::Pipe;
use crate::socket::HostSocket;
use dsx_kernel::guard::Peers;
use dsx_kernel::localhost::Head;
use std::io::{Error, Result};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_INVALID_DATA, ERROR_IO_PENDING, HANDLE, STATUS_PENDING,
};
use windows_sys::Win32::Networking::WinSock::{
    sendto, setsockopt, WSAIoctl, WSARecvFrom, AF_INET, AF_INET6, IN6_ADDR, IN6_ADDR_0, IN_ADDR,
    IN_ADDR_0, SIO_UDP_CONNRESET, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_STORAGE, SOL_SOCKET,
    SO_RCVBUF, WSABUF,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// How many bytes the host keeps for the socket, as for any other of the guest's.
const KEPT: u32 = 1 << 20;

/// Room for the longest datagram there is with its head.
const ROOM: usize = Head::LENGTH + 65535;

/// `at` as the host's calls take it, and how long that is.
pub(crate) fn told(at: SocketAddr) -> (SOCKADDR_STORAGE, i32) {
    // SAFETY: zeros are no address, and there is room for either kind.
    unsafe {
        let mut place: SOCKADDR_STORAGE = std::mem::zeroed();
        let length = match at {
            SocketAddr::V4(at) => {
                (&raw mut place).cast::<SOCKADDR_IN>().write(SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_port: at.port().to_be(),
                    sin_addr: IN_ADDR {
                        S_un: IN_ADDR_0 {
                            S_addr: u32::from_ne_bytes(at.ip().octets()),
                        },
                    },
                    sin_zero: [0; 8],
                });
                size_of::<SOCKADDR_IN>()
            }
            SocketAddr::V6(at) => {
                (&raw mut place).cast::<SOCKADDR_IN6>().write(SOCKADDR_IN6 {
                    sin6_family: AF_INET6,
                    sin6_port: at.port().to_be(),
                    sin6_addr: IN6_ADDR {
                        u: IN6_ADDR_0 {
                            Byte: at.ip().octets(),
                        },
                    },
                    ..Default::default()
                });
                size_of::<SOCKADDR_IN6>()
            }
        };
        (place, length as i32)
    }
}

/// The address that the host wrote to `place`.
fn heard(place: &SOCKADDR_STORAGE) -> Option<SocketAddr> {
    let place = std::ptr::from_ref(place);
    // SAFETY: the host wrote an address of the family it says, and there is room for either.
    unsafe {
        match (*place).ss_family {
            AF_INET => {
                let at = &*place.cast::<SOCKADDR_IN>();
                let ip = Ipv4Addr::from(at.sin_addr.S_un.S_addr.to_ne_bytes());
                Some((ip, u16::from_be(at.sin_port)).into())
            }
            AF_INET6 => {
                let at = &*place.cast::<SOCKADDR_IN6>();
                let ip = Ipv6Addr::from(at.sin6_addr.u.Byte);
                Some((ip, u16::from_be(at.sin6_port)).into())
            }
            _ => None,
        }
    }
}

/// One way: a call under way at a time, and the bytes it is about.
struct OneWay {
    handle: HANDLE,
    done: OwnedHandle,
    /// The host's while a call is under way.
    under: *mut OVERLAPPED,
    begun: bool,
    /// Room that is written as far as a datagram is long, so that the rest takes no memory.
    bytes: Vec<u8>,
}

impl OneWay {
    /// For calls on `handle`, which stays open for as long as this is there, with so much `room`.
    fn new(handle: HANDLE, room: usize) -> Result<Self> {
        // SAFETY: an event of this process alone, owned by what is made.
        let done = unsafe { CreateEventW(null(), 1, 0, null()) };
        if done.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: just made.
        let done = unsafe { OwnedHandle::from_raw_handle(done) };
        Ok(Self {
            handle,
            done,
            under: Box::into_raw(Box::default()),
            begun: false,
            bytes: Vec::with_capacity(room),
        })
    }

    /// Begins `call`, which says whether it ended at once or is under way by itself when it is not 0,
    /// as the host's calls do.
    fn begin(&mut self, call: impl FnOnce(HANDLE, *mut u8, *mut OVERLAPPED) -> i32) -> Result<()> {
        // SAFETY: nothing is under way, so it is this one's.
        unsafe {
            *self.under = OVERLAPPED {
                hEvent: self.done.as_raw_handle(),
                ..Default::default()
            };
        }
        // SAFETY: nothing was called since.
        if call(self.handle, self.bytes.as_mut_ptr(), self.under) == 0
            && unsafe { GetLastError() } != ERROR_IO_PENDING
        {
            return Err(Error::last_os_error());
        }
        self.begun = true;
        Ok(())
    }

    /// How many bytes it was about, once it has ended.
    fn ended(&mut self) -> Option<Result<usize>> {
        // SAFETY: a word that the host writes when the call has ended.
        let state = unsafe { (&raw const (*self.under).Internal).read_volatile() };
        if !self.begun || state == STATUS_PENDING as usize {
            return None;
        }
        self.begun = false;
        Some(self.wait())
    }

    fn wait(&self) -> Result<usize> {
        let mut count = 0;
        // SAFETY: the call that was begun last, which is over once this returns.
        match unsafe { GetOverlappedResult(self.handle, self.under, &mut count, 1) } {
            0 => Err(Error::last_os_error()),
            _ => Ok(count as usize),
        }
    }
}

impl Drop for OneWay {
    fn drop(&mut self) {
        if self.begun {
            // SAFETY: the handle is open, and the call is this one's.
            unsafe { CancelIoEx(self.handle, self.under) };
            let _ = self.wait();
        }
        // SAFETY: made as a box, and the host has nothing of it any more.
        drop(unsafe { Box::from_raw(self.under) });
    }
}

/// Whose the next datagram is, which the host writes while it waits for one.
#[derive(Default)]
struct Asker {
    place: SOCKADDR_STORAGE,
    length: i32,
}

/// Sends `bytes`, what the guest said to so many at once, to those of them that `peers` has. How many of
/// the bytes that was, the rest being the beginning of another, or `None` when it says no more.
fn deliver(socket: &HostSocket, peers: &Peers, bytes: &[u8]) -> Option<usize> {
    let mut used = 0;
    while let Some((head, rest)) = bytes[used..].split_first_chunk() {
        let head = Head::of(head);
        if head.peer.port() == 0 {
            return None;
        }
        let Some(datagram) = rest.get(..usize::from(head.length)) else {
            break;
        };
        used += Head::LENGTH + datagram.len();
        if peers.has((head.peer.ip(), head.peer.port())) {
            let (to, length) = told(head.peer);
            // One that does not get there is lost, as any may be.
            // SAFETY: the bytes and an address as long as is said, read during the call.
            unsafe {
                sendto(
                    socket.handle(),
                    datagram.as_ptr(),
                    datagram.len() as i32,
                    0,
                    (&raw const to).cast(),
                    length,
                )
            };
        }
    }
    Some(used)
}

/// Has the kernel's process at the other end of `pipe` hear what comes to `socket` and answer it, until it
/// says that it is over or closes the pipe. The socket is closed by then.
pub(crate) fn run(pipe: &Pipe, socket: HostSocket) -> Result<()> {
    let (room, off, mut count) = (KEPT, 0u32, 0);
    // SAFETY: an open socket, and words of this function's.
    unsafe {
        let kept = (&raw const room).cast();
        setsockopt(socket.handle(), SOL_SOCKET, SO_RCVBUF, kept, 4);
        // That nobody was there for an answer is no news to a server.
        WSAIoctl(
            socket.handle(),
            SIO_UDP_CONNRESET,
            (&raw const off).cast(),
            4,
            null_mut(),
            0,
            &mut count,
            null_mut(),
            None,
        );
    }
    // Each is let go of before what its call is about.
    let from = Whose(Box::into_raw(Box::default()));
    let mut answers = OneWay::new(pipe.handle(), ROOM)?;
    let mut comes = OneWay::new(socket.handle() as HANDLE, ROOM)?;
    // What it is about is what came.
    let mut goes = OneWay::new(pipe.handle(), 0)?;
    let mut peers = Peers::default();
    let hear = |comes: &mut OneWay| {
        comes.begin(|socket, to, under| {
            let room = WSABUF {
                len: (ROOM - Head::LENGTH) as u32,
                // SAFETY: a head has room before it.
                buf: unsafe { to.add(Head::LENGTH) },
            };
            let mut flags = 0;
            // SAFETY: the room and the address are there until the call has ended.
            unsafe {
                (*from.0).length = size_of::<SOCKADDR_STORAGE>() as i32;
                let error = WSARecvFrom(
                    socket as usize,
                    &room,
                    1,
                    null_mut(),
                    &mut flags,
                    (&raw mut (*from.0).place).cast(),
                    &raw mut (*from.0).length,
                    under,
                    None,
                );
                i32::from(error == 0)
            }
        })
    };
    // The bytes that came of the guest's answers, and were not sent.
    let mut kept = 0;
    let listen = |answers: &mut OneWay, kept: usize| {
        answers.begin(|pipe, to, under| {
            // SAFETY: so much room is left, until the call has ended.
            unsafe { ReadFile(pipe, to.add(kept), (ROOM - kept) as u32, null_mut(), under) }
        })
    };
    hear(&mut comes)?;
    listen(&mut answers, kept)?;
    loop {
        let mut idle = true;
        if let Some(count) = answers.ended() {
            idle = false;
            kept += count?;
            // SAFETY: the host wrote so many, one call after the other.
            let bytes = unsafe { std::slice::from_raw_parts_mut(answers.bytes.as_mut_ptr(), kept) };
            let Some(used) = deliver(&socket, &peers, bytes) else {
                return Ok(());
            };
            bytes.copy_within(used.., 0);
            kept -= used;
            listen(&mut answers, kept)?;
        }
        if let Some(count) = comes.ended() {
            idle = false;
            let count = count?;
            // SAFETY: the call that wrote it has ended.
            let peer = heard(unsafe { &(*from.0).place });
            let peer = peer.ok_or(Error::from_raw_os_error(ERROR_INVALID_DATA as i32))?;
            peers.keep((peer.ip(), peer.port()));
            let head = Head {
                length: count as u16,
                peer,
            };
            let bytes = comes.bytes.as_mut_ptr();
            // SAFETY: a head has room before the datagram.
            unsafe { bytes.cast::<[u8; Head::LENGTH]>().write(head.bytes()) };
            goes.begin(|pipe, _, under| {
                let length = (Head::LENGTH + count) as u32;
                // SAFETY: so many were written, which stay until the call has ended: nothing else comes
                // before that.
                unsafe { WriteFile(pipe, bytes, length, null_mut(), under) }
            })?;
        }
        if let Some(went) = goes.ended() {
            idle = false;
            went?;
            hear(&mut comes)?;
        }
        if idle {
            // Either it is waited for that something comes, or that the last has gone.
            let other = if goes.begun { &goes } else { &comes };
            let both = [&answers.done, &other.done].map(AsRawHandle::as_raw_handle);
            // SAFETY: two open events.
            unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) };
        }
    }
}

/// The room of an [`Asker`], which the host has while a call is under way.
struct Whose(*mut Asker);

impl Drop for Whose {
    fn drop(&mut self) {
        // SAFETY: made as a box, and freed once.
        drop(unsafe { Box::from_raw(self.0) });
    }
}
