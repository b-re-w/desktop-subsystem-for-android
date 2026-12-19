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
    use super::{Answer, Asker, Request};

    pub(super) enum Handle {}

    impl Handle {
        pub(super) fn new(_: usize, _: bool) -> Result<Self, i32> {
            Err(super::UNREACHABLE)
        }
    }

    impl Asker for Handle {
        fn room(&self, _: usize) -> usize {
            match *self {}
        }
        fn send(&self, _: &Request, _: &[u8], _: Answer) -> Result<(), i32> {
            match *self {}
        }
        fn close(&self) {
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
    /// socket's send buffer, as its program set it. When they keep that much, the oldest are
    /// given up on.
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

/// The host's side of a socket's echo requests: one handle of the host's, whose requests end
/// together when it is closed. A socket has one or a few: requests go out with the newest, and
/// closing the oldest is how the room that requests keep while they wait is given back.
pub trait Asker: Send + Sync {
    /// How many bytes a request with `length` bytes after its header keeps while it waits.
    fn room(&self, length: usize) -> usize;
    /// Sends the request with `bytes` after its header. `answer` is given what came back, or
    /// nothing, once the host is done with the request: also when this is closed meanwhile.
    fn send(&self, request: &Request, bytes: &[u8], answer: Answer) -> Result<(), i32>;
    /// Ends every request that still waits, and the handle.
    fn close(&self);
}

/// Where what came back for one request goes. Dropped without [`Answer::give`], nothing came.
pub struct Answer {
    place: Arc<Place>,
    generation: u64,
    room: usize,
    given: bool,
}

impl Answer {
    /// This came back for the request, if anything did.
    pub fn give(mut self, came: Option<Came>) {
        self.given = true;
        self.place.answered(self.generation, self.room, came);
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if !self.given {
            self.place.answered(self.generation, self.room, None);
        }
    }
}

/// A handle of the host's for a socket's requests, and the room its waiting requests keep.
struct Generation {
    number: u64,
    asker: Arc<dyn Asker>,
    waiting: usize,
}

struct State {
    came: VecDeque<Came>,
    /// The kernel asked in vain, and is to be told of what comes next.
    watching: bool,
    /// The handles whose requests may still be answered, the newest last.
    live: VecDeque<Generation>,
    next: u64,
    over: bool,
}

/// One socket's requests.
struct Place {
    number: u64,
    links: Weak<Shared>,
    state: Mutex<State>,
}

impl Place {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn add(&self, asker: Arc<dyn Asker>) {
        let mut state = self.state();
        let number = state.next;
        state.next += 1;
        state.live.push_back(Generation {
            number,
            asker,
            waiting: 0,
        });
    }

    /// Sends the request. A ping socket of the kernel's own keeps nothing of a request once it
    /// went, and takes an answer whenever it comes; here a request keeps room until its answer
    /// comes. So when the room that the socket's send buffer gives (`request.room`) is used up,
    /// the oldest requests are given up on, by closing the handle they went with, and sending
    /// never fails for it. Once the newest handle's requests keep half of that room, the next
    /// go with a new handle, from `open`, so that there is an older one to close.
    fn send(
        self: &Arc<Self>,
        request: &Request,
        bytes: &[u8],
        open: &mut dyn FnMut() -> Result<Box<dyn Asker>, i32>,
    ) -> Result<(), i32> {
        let half = (request.room / 2).max(1);
        let fresh = {
            let state = self.state();
            if state.over {
                return Err(GONE);
            }
            state
                .live
                .back()
                .is_none_or(|newest| newest.waiting >= half)
        };
        if fresh {
            self.add(Arc::from(open()?));
        }
        let mut retired = Vec::new();
        let (answer, asker) = {
            let mut state = self.state();
            let newest = state.live.back().ok_or(GONE)?;
            let room = newest.asker.room(bytes.len());
            let kept = |state: &State| state.live.iter().map(|it| it.waiting).sum::<usize>();
            while state.live.len() > 1 && kept(&state) + room > request.room {
                retired.extend(state.live.pop_front().map(|oldest| oldest.asker));
            }
            let newest = state.live.back_mut().ok_or(GONE)?;
            newest.waiting += room;
            let answer = Answer {
                place: self.clone(),
                generation: newest.number,
                room,
                given: false,
            };
            (answer, newest.asker.clone())
        };
        // Their requests end with them, and give their room back as they do.
        for asker in retired {
            asker.close();
        }
        asker.send(request, bytes, answer)
    }

    /// The request that waited with `room` bytes on the handle `generation` waits no more,
    /// and this came back for it, if anything did.
    fn answered(&self, generation: u64, room: usize, came: Option<Came>) {
        let mut state = self.state();
        if let Some(it) = state.live.iter_mut().find(|it| it.number == generation) {
            it.waiting -= room;
        }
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

/// The host's side of echo requests with `handle`, which a guest process opened for echo
/// requests of IPv6 or of IPv4, and which this takes over.
pub fn asker(handle: usize, ipv6: bool) -> Result<Box<dyn Asker>, i32> {
    Ok(Box::new(host::Handle::new(handle, ipv6)?))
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

    /// Sends requests with `asker` first.
    pub(crate) fn open(&self, links: &Arc<Shared>, asker: Box<dyn Asker>) -> u64 {
        let place = Arc::new(Place {
            number: links.number(),
            links: Arc::downgrade(links),
            state: Mutex::new(State {
                came: VecDeque::new(),
                watching: false,
                live: VecDeque::new(),
                next: 0,
                over: false,
            }),
        });
        place.add(Arc::from(asker));
        self.places().insert(place.number, place.clone());
        place.number
    }

    pub(crate) fn has(&self, number: u64) -> bool {
        self.places().contains_key(&number)
    }

    pub(crate) fn send(
        &self,
        number: u64,
        request: &Request,
        bytes: &[u8],
        open: &mut dyn FnMut() -> Result<Box<dyn Asker>, i32>,
    ) -> Result<(), i32> {
        let place = self.place(number).ok_or(GONE)?;
        place.send(request, bytes, open)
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
    let live = std::mem::take(&mut state.live);
    drop(state);
    for generation in live {
        generation.asker.close();
    }
}

impl Drop for Echoes {
    fn drop(&mut self) {
        let places = std::mem::take(&mut *self.places());
        for place in places.into_values() {
            end(&place);
        }
    }
}
