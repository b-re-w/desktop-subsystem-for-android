//! The echo requests of ICMP that a guest's program sends, as `ping` does.
//!
//! The host gives a program without privileges no socket for ICMP, but it sends an echo request
//! for any program and says what came back for it. So the guest's kernel says what a request
//! carries, and the host sends it with the handle for echo requests that the program's own host
//! process opened: to the host it is that program that sends it. What came back waits here until
//! the kernel takes it, and the kernel is told when there is something, once it asked in vain.

use crate::links::Shared;
use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

#[cfg(windows)]
#[path = "echoes.mingw.rs"]
mod host;
#[cfg(not(windows))]
mod host {
    //! No guest process runs on these hosts yet, so there is no handle of one.
    use super::{Place, Request};
    use std::sync::Arc;

    pub(super) enum Handle {}

    impl Handle {
        pub(super) fn new(_: usize, _: bool) -> Result<Self, i32> {
            Err(super::UNREACHABLE)
        }
        pub(super) fn send(&self, _: &Arc<Place>, _: &Request, _: &[u8]) -> Result<(), i32> {
            match *self {}
        }
        pub(super) fn close(&self) {
            match *self {}
        }
    }
}

/// The kernel's error number for a network that cannot be reached (`ENETUNREACH`).
#[cfg_attr(windows, expect(dead_code, reason = "Windows says why itself"))]
const UNREACHABLE: i32 = 101;
/// The kernel's error number for what cannot be done without waiting (`EAGAIN`).
pub const AGAIN: i32 = 11;
/// The kernel's error number for a socket that is not there (`EBADF`).
const GONE: i32 = 9;
/// The kernel's error number for a socket with no room for more (`ENOBUFS`).
#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "only a host that sends waits for answers")
)]
const FULL: i32 = 105;

/// The most bytes of options that an IPv4 header has.
pub const OPTIONS: usize = 40;

/// One echo request, as the kernel says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// Where it goes. The port means nothing.
    pub to: SocketAddr,
    /// The request's number, as the program gave it, which its answer has too.
    pub sequence: u16,
    /// How many networks it may cross.
    pub hops: u8,
    /// The type of service (IPv4) or the traffic class (IPv6).
    pub tos: u8,
    /// It goes whole or not at all.
    pub whole: bool,
    /// The options of IPv4 it goes with, as its header has them: the first `options_length`
    /// bytes. IPv6 has none for it.
    pub options: [u8; OPTIONS],
    pub options_length: usize,
    /// How many bytes the requests of its socket that wait for their answers may keep: the
    /// socket's send buffer, as its program set it. A request waits until its answer comes or
    /// the socket is closed, as a ping socket of the kernel's own takes an answer whenever it
    /// comes, so a program that sends more to a computer that never answers is told that there
    /// is no room, as the kernel tells it of a socket whose buffer is full.
    pub room: usize,
}

/// What came back for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Came {
    /// Who answered, or who told of the error. The port means nothing.
    pub from: SocketAddr,
    /// Where the request went.
    pub to: SocketAddr,
    pub sequence: u16,
    /// How many networks the answer could still have crossed, 0 when the host does not say.
    pub hops: u8,
    pub what: What,
    /// The options of IPv4 the answer came with, as its header has them.
    pub options: Vec<u8>,
    /// What the answer brought back.
    pub bytes: Vec<u8>,
}

/// An answer, or an error that another computer told of, as ICMP of the request's kind numbers
/// them (ICMPv6 for IPv6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Reply,
    Error {
        kind: u8,
        code: u8,
        /// What the error says more: the size that fits, or 0.
        info: u32,
    },
}

impl What {
    /// The ICMP type of an echo reply, for IPv6 or IPv4.
    pub fn reply_kind(ipv6: bool) -> u8 {
        if ipv6 {
            129
        } else {
            0
        }
    }
}

struct State {
    came: VecDeque<Came>,
    /// The kernel asked in vain, and is to be told of what comes next.
    watching: bool,
    /// How many bytes the requests that wait for an answer keep.
    waiting: usize,
    over: bool,
}

/// One socket's requests.
struct Place {
    number: u64,
    links: Weak<Shared>,
    handle: host::Handle,
    state: Mutex<State>,
}

#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "only a host that sends waits for answers")
)]
impl Place {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// A request is to wait for its answer with `room` bytes, of the `most` that the socket's
    /// requests may keep. [`FULL`] when there are too many.
    fn wait(&self, room: usize, most: usize) -> Result<(), i32> {
        let mut state = self.state();
        if state.over {
            return Err(GONE);
        }
        // As the kernel lets a socket send while what it sent before keeps less than its buffer.
        if state.waiting >= most {
            return Err(FULL);
        }
        state.waiting += room;
        Ok(())
    }

    /// The request that waited with `room` bytes waits no more, and this came back for it, if
    /// anything did.
    fn answered(&self, room: usize, came: Option<Came>) {
        let mut state = self.state();
        state.waiting -= room;
        let Some(came) = came.filter(|_| !state.over) else {
            return;
        };
        state.came.push_back(came);
        if std::mem::take(&mut state.watching) {
            drop(state);
            if let Some(links) = self.links.upgrade() {
                links.tell(self.number);
            }
        }
    }
}

/// The ping sockets of one kernel.
#[derive(Default)]
pub(crate) struct Echoes(Mutex<BTreeMap<u64, Arc<Place>>>);

impl Echoes {
    fn places(&self) -> MutexGuard<'_, BTreeMap<u64, Arc<Place>>> {
        self.0.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn place(&self, number: u64) -> Option<Arc<Place>> {
        self.places().get(&number).cloned()
    }

    /// Sends requests with `handle`, which a guest process opened for echo requests of IPv6 or
    /// of IPv4, and which this takes over.
    pub(crate) fn open(&self, links: &Arc<Shared>, handle: usize, ipv6: bool) -> Result<u64, i32> {
        let handle = host::Handle::new(handle, ipv6)?;
        let place = Arc::new(Place {
            number: links.number(),
            links: Arc::downgrade(links),
            handle,
            state: Mutex::new(State {
                came: VecDeque::new(),
                watching: false,
                waiting: 0,
                over: false,
            }),
        });
        self.places().insert(place.number, place.clone());
        Ok(place.number)
    }

    pub(crate) fn has(&self, number: u64) -> bool {
        self.places().contains_key(&number)
    }

    pub(crate) fn send(&self, number: u64, request: &Request, bytes: &[u8]) -> Result<(), i32> {
        let place = self.place(number).ok_or(GONE)?;
        place.handle.send(&place, request, bytes)
    }

    /// Takes what came back next. [`AGAIN`] when nothing is there: the kernel is told of the
    /// next then.
    pub(crate) fn receive(&self, number: u64) -> Result<Came, i32> {
        let place = self.place(number).ok_or(GONE)?;
        let mut state = place.state();
        match state.came.pop_front() {
            Some(came) => Ok(came),
            None => {
                state.watching = true;
                Err(AGAIN)
            }
        }
    }

    pub(crate) fn close(&self, number: u64) {
        let place = self.places().remove(&number);
        if let Some(place) = place {
            end(&place);
        }
    }
}

/// Nothing is sent any more, and what still comes back goes nowhere.
fn end(place: &Place) {
    let mut state = place.state();
    state.over = true;
    state.came.clear();
    drop(state);
    place.handle.close();
}

impl Drop for Echoes {
    fn drop(&mut self) {
        let places = std::mem::take(&mut *self.places());
        for place in places.into_values() {
            end(&place);
        }
    }
}
