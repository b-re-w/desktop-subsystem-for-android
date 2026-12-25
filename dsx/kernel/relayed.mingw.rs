//! A socket for datagrams at localhost that a program outside this process's container has
//! ([`Way::Relay`]).
//!
//! Each datagram is one write to the pipe, with a [`Head`] before it, either way. So all of it is there
//! when its head is, and nothing here waits for the other side. While the pipe takes no more, neither
//! does the guest's socket.
//!
//! [`Way::Relay`]: crate::localhost::Way::Relay

use super::super::{Place, GONE, TOO_LONG, UNREACHABLE};
use crate::apart::locked;
use crate::links::host::{close_pipe, Busy};
use crate::localhost::Head;
use std::cell::UnsafeCell;
use std::io;
use std::net::SocketAddr;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_IO_PENDING, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{
    ReadFile, SetFileCompletionNotificationModes, WriteFile,
};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::Win32::System::WindowsProgramming::FILE_SKIP_COMPLETION_PORT_ON_SUCCESS;
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// The longest datagram there is, with its own head and that of IPv6 or of IPv4.
const LONGEST: usize = 65535;
const HEAD: usize = 8;
const HEAD_IPV4: usize = 20;

pub(super) struct Relayed {
    at: SocketAddr,
    /// For the calls of this whose end is not told to the pool of threads.
    done: Event,
    heard: Mutex<Heard>,
}

#[derive(Default)]
struct Heard {
    /// Of the next datagram, whose bytes are still in the pipe.
    head: Option<Head>,
    /// The next head is waited for. Nobody else reads the pipe then.
    waits: bool,
    /// The one other side that it is for.
    only: Option<SocketAddr>,
}

/// The wait for the next head.
struct Waits {
    place: Arc<Place>,
    bytes: UnsafeCell<[u8; Head::LENGTH]>,
}

// SAFETY: the host alone writes the bytes until the wait has ended, and nobody after that.
unsafe impl Sync for Waits {}

impl Waits {
    /// So many bytes of the head came. None when the other side is gone.
    fn over(&self, count: usize) {
        if let Some(relayed) = &self.place.socket.relayed {
            let mut heard = locked(&relayed.heard);
            heard.waits = false;
            if count == Head::LENGTH {
                // SAFETY: the host wrote it, and does no more.
                heard.head = Some(Head::of(unsafe { &*self.bytes.get() }));
            }
        }
    }
}

/// A datagram that the pipe may have no room for yet.
struct Goes {
    place: Arc<Place>,
    bytes: Vec<u8>,
}

impl Relayed {
    /// `pipe` is this one's to close.
    pub(super) fn new(pipe: HANDLE, at: SocketAddr) -> io::Result<(Busy, Self)> {
        // SAFETY: the caller gives the pipe away.
        let busy = unsafe { Busy::new(pipe, leave) }?;
        // What ends at once is nothing to tell a thread of.
        // SAFETY: the pipe is open.
        let quiet = busy.with(|pipe| unsafe {
            SetFileCompletionNotificationModes(pipe, FILE_SKIP_COMPLETION_PORT_ON_SUCCESS as u8)
        });
        if quiet == Some(0) {
            return Err(io::Error::last_os_error());
        }
        let this = Self {
            at,
            done: Event::new()?,
            heard: Mutex::default(),
        };
        Ok((busy, this))
    }

    pub(super) fn peer(&self, to: Option<SocketAddr>) -> SocketAddr {
        locked(&self.heard).only = to;
        self.at
    }

    /// Whether it went at once. If not, [`Place::went`] is called once it has.
    pub(super) fn send(
        &self,
        busy: &Busy,
        place: &Arc<Place>,
        to: Option<SocketAddr>,
        bytes: &[u8],
    ) -> Result<bool, i32> {
        let peer = to.or(locked(&self.heard).only).ok_or(UNREACHABLE)?;
        let heads = HEAD + if self.at.is_ipv4() { HEAD_IPV4 } else { 0 };
        if bytes.len() > LONGEST - heads {
            return Err(TOO_LONG);
        }
        let head = Head {
            length: bytes.len() as u16,
            peer,
        };
        let goes = Arc::new(Goes {
            place: place.clone(),
            bytes: [&head.bytes(), bytes].concat(),
        });
        let (from, length) = (goes.bytes.as_ptr(), goes.bytes.len() as u32);
        busy.start_or_end(
            &goes,
            |goes, _, _| goes.place.went(),
            // SAFETY: what is under way keeps the bytes.
            |pipe, under| unsafe { WriteFile(pipe, from, length, null_mut(), under) },
        )
        .map(|ended| ended.is_some())
        .map_err(|_| GONE)
    }

    pub(super) fn receive(
        &self,
        busy: &Busy,
        to: &mut [u8],
    ) -> Result<Option<(usize, SocketAddr)>, i32> {
        let mut heard = locked(&self.heard);
        if heard.waits {
            return Ok(None);
        }
        let take = |pipe| loop {
            let head = match heard.head.take() {
                Some(head) => head,
                None if !is_there(pipe)? => return Ok(None),
                None => {
                    let mut bytes = [0; Head::LENGTH];
                    self.read(pipe, &mut bytes)?;
                    Head::of(&bytes)
                }
            };
            let length = usize::from(head.length);
            let fits = length <= to.len();
            match fits {
                true => self.read(pipe, &mut to[..length])?,
                false => self.read(pipe, &mut vec![0; length])?,
            }
            if heard.only.is_none_or(|only| only == head.peer) {
                return match fits {
                    true => Ok(Some((length, head.peer))),
                    false => Err(TOO_LONG),
                };
            }
        };
        busy.with(take).unwrap_or(Err(GONE))
    }

    /// Has [`Place::stirred`] called once something is there. False when something is already.
    pub(super) fn watch(&self, busy: &Busy, place: &Arc<Place>) -> Result<bool, i32> {
        {
            let mut heard = locked(&self.heard);
            if heard.waits || heard.head.is_some() {
                return Ok(heard.waits);
            }
            heard.waits = true;
        }
        let waits = Arc::new(Waits {
            place: place.clone(),
            bytes: UnsafeCell::default(),
        });
        let to = waits.bytes.get();
        let begun = busy.start_or_end(
            &waits,
            |waits, _, count| {
                waits.over(count);
                waits.place.stirred();
            },
            // SAFETY: what is under way keeps the room, which is as large as is said.
            |pipe, under| unsafe {
                ReadFile(pipe, to.cast(), Head::LENGTH as u32, null_mut(), under)
            },
        );
        match begun {
            Ok(None) => Ok(true),
            Ok(Some(count)) => {
                waits.over(count);
                Ok(false)
            }
            Err(_) => {
                waits.over(0);
                Err(GONE)
            }
        }
    }

    /// Fills `to` from the pipe, where all of it is.
    fn read(&self, pipe: HANDLE, to: &mut [u8]) -> Result<(), i32> {
        if to.is_empty() {
            return Ok(());
        }
        match self.done.read(pipe, to, false) {
            Ok(count) if count == to.len() => Ok(()),
            // Whoever is there says something else than is agreed on.
            _ => Err(GONE),
        }
    }
}

/// Whether a head is in the pipe.
fn is_there(pipe: HANDLE) -> Result<bool, i32> {
    let mut count = 0;
    // SAFETY: an open pipe, and a word of this function's.
    let said = unsafe { PeekNamedPipe(pipe, null_mut(), 0, null_mut(), &mut count, null_mut()) };
    match said {
        0 => Err(GONE),
        _ => Ok(count as usize >= Head::LENGTH),
    }
}

/// Has the other side let go of the socket, and closes the pipe once it has: the port is free then. What was
/// under way before is over by then too, as the other side always takes what comes, and closes the pipe
/// once it has heard of this.
unsafe fn leave(pipe: HANDLE) {
    let end = Head {
        length: 0,
        peer: (std::net::Ipv4Addr::UNSPECIFIED, 0).into(),
    };
    if let Ok(done) = Event::new() {
        if done.write(pipe, &end.bytes()).is_ok() {
            // What came and nobody took goes with it.
            let mut rest = [0; 512];
            while done.read(pipe, &mut rest, true).is_ok() {}
        }
    }
    // SAFETY: the caller's contract.
    unsafe { close_pipe(pipe) };
}

/// Says that a call ended, which the pool of threads hears nothing of.
struct Event(OwnedHandle);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: an event of this process alone, owned by what is made.
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: just made.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    /// How many bytes came. Without `waits` it is given up when none are there.
    fn read(&self, pipe: HANDLE, to: &mut [u8], waits: bool) -> io::Result<usize> {
        let (to, room) = (to.as_mut_ptr(), to.len() as u32);
        // SAFETY: room of the size given, which outlives the call: its end is waited for.
        self.end(pipe, waits, |under| unsafe {
            ReadFile(pipe, to, room, null_mut(), under)
        })
    }

    fn write(&self, pipe: HANDLE, bytes: &[u8]) -> io::Result<usize> {
        // SAFETY: as above.
        self.end(pipe, true, |under| unsafe {
            WriteFile(pipe, bytes.as_ptr(), bytes.len() as u32, null_mut(), under)
        })
    }

    fn end(
        &self,
        pipe: HANDLE,
        waits: bool,
        begin: impl FnOnce(*mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        let mut under = OVERLAPPED {
            // The lowest bit keeps it from the pool.
            hEvent: self.0.as_raw_handle().map_addr(|at| at | 1),
            ..Default::default()
        };
        // SAFETY: nothing was called since `begin`.
        if begin(&mut under) == 0 {
            match unsafe { GetLastError() } {
                // SAFETY: what is under way is this function's, and ends before it returns.
                ERROR_IO_PENDING if !waits => unsafe {
                    CancelIoEx(pipe, &under);
                },
                ERROR_IO_PENDING => {}
                error => return Err(io::Error::from_raw_os_error(error as i32)),
            }
        }
        let mut count = 0;
        // SAFETY: what was begun above, which is over once this returns.
        match unsafe { GetOverlappedResult(pipe, &under, &mut count, 1) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(count as usize),
        }
    }
}
