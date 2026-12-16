//! Connections between a program of the guest and a program of the host.
//!
//! The guest's program asks its kernel for one by name, and has a stream socket. What it sends
//! is copied once, into the room this file keeps for the host to take it from, and what comes
//! is copied once out of such room: the kernel is in this process, so it is told where the
//! bytes are instead of being handed them. Nothing waits here. Whatever the host does for a
//! connection it does in its own time, and the kernel is told by an interrupt that there is
//! something to look at.
//!
//! A connection that leaves the computer is the same thing over a socket of the host's. The
//! guest's kernel has made no packet of it: the host's own network does all of that.
//!
//! How the host carries the bytes is its own (`links.mingw.rs`: a named pipe, and
//! `sockets.mingw.rs`).

use crate::datagrams::{Datagrams, Wanted};
use crate::listens::Listens;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::mem::MaybeUninit;
use std::net::{IpAddr, SocketAddr};
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

#[cfg(windows)]
#[path = "links.mingw.rs"]
pub(crate) mod host;
#[cfg(windows)]
#[path = "sockets.mingw.rs"]
pub(crate) mod sockets;
#[cfg(not(windows))]
mod sockets {
    //! No guest process runs on these hosts yet, so there is no socket of one.
    use super::{Link, SocketAddr, UNREACHABLE};
    use std::sync::Arc;

    pub(super) fn connect(
        _: &Arc<Link>,
        _: usize,
        _: Option<SocketAddr>,
        _: SocketAddr,
    ) -> Result<(), i32> {
        Err(UNREACHABLE)
    }

    pub(super) fn accepted(_: &Arc<Link>, _: usize) -> Result<SocketAddr, i32> {
        Err(UNREACHABLE)
    }
}
#[cfg(not(windows))]
mod host {
    //! No guest process runs on these hosts yet, so nothing asks for a connection.
    use super::{Link, Program};
    use std::sync::Arc;

    pub(super) fn carry(link: &Arc<Link>, _: &Program) {
        link.refused();
    }

    pub(super) fn over(_: usize) -> std::io::Result<Box<dyn super::Carrier>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// How many bytes wait in each direction at most.
pub const ROOM: usize = 64 * 1024;

/// What a connection is in now, for the kernel: its `HOSTED_LINK_*`.
pub const BYTES: u64 = 1;
/// More can be sent.
pub const SPACE: u64 = 2;
/// The host's program answered.
pub const MADE: u64 = 4;
/// Nothing comes after the bytes that wait.
pub const ENDED: u64 = 8;
/// What is sent goes nowhere.
pub const BROKEN: u64 = 16;

/// The kernel's error number for a network that cannot be reached (`ENETUNREACH`).
#[cfg_attr(windows, expect(dead_code, reason = "Windows says why itself"))]
const UNREACHABLE: i32 = 101;

/// What can be set of a connection that leaves the computer, as the kernel numbers it
/// (`HOSTED_SOCKET_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// Send small pieces at once, and do not wait to send them together.
    NoDelay(bool),
    /// Ask now and then whether the other side is still there, or never.
    KeepAlive(Option<KeepAlive>),
    /// Closing it breaks the connection off, and the other side sees it as broken.
    Reset,
    /// Datagrams go as they are or not at all, and never in pieces.
    Whole(bool),
    /// Datagrams may go to everybody on a network at once.
    Broadcast(bool),
    /// How datagrams to a group go.
    Group(Group),
}

/// When the other side of a quiet connection is asked whether it is still there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepAlive {
    /// After so many seconds in which nothing was heard of it.
    pub quiet: u32,
    /// Again after so many seconds without an answer.
    pub again: u32,
    /// It is gone when so many questions had no answer.
    pub questions: u32,
}

/// How datagrams to the groups of one kind of addresses go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Group {
    pub ipv6: bool,
    /// The host's number for the network they go out on, 0 for the one it chooses.
    pub network: u32,
    /// How many networks they cross at most.
    pub hops: u8,
    /// Whether the members on this computer get them too.
    pub here: bool,
}

/// Who runs a program of the host that the guest reaches. Anyone may have taken its place, so the
/// host is asked whose the place is before the guest has the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keeper {
    /// The user this process runs for.
    User,
    /// The host's own service, as whom no user's program can run.
    Service,
}

/// A program of the host that the guest can reach.
#[derive(Debug, Clone)]
pub struct Program {
    /// What the guest calls it.
    pub name: String,
    /// Where it answers: on Windows, the whole name of a named pipe.
    pub place: String,
    pub keeper: Keeper,
}

/// Takes the bytes of one connection between this process's memory and the host. Each call
/// starts something, or says why not as the kernel's error number, 0 for none; [`Link::came`] or
/// [`Link::went`] then says once how it ended, from a thread of the host's, never from inside the
/// call. The memory is the connection's, which the carrier keeps until then.
trait Carrier: Send + Sync {
    fn read(&self, link: &Arc<Link>, to: *mut u8, room: usize) -> Result<(), i32>;
    fn write(&self, link: &Arc<Link>, from: *const u8, length: usize) -> Result<(), i32>;
    /// Whether [`Carrier::read`] needs no memory, and only has [`Link::stirred`] called once
    /// there is something to [`Carrier::take`].
    fn watches(&self) -> bool {
        false
    }
    /// Takes what is there already, without waiting: so many bytes, 0 at the stream's end, or
    /// `None` when there is nothing after all.
    fn take(&self, _to: *mut u8, _room: usize) -> Result<Option<usize>, i32> {
        Ok(None)
    }
    /// Has what was started end soon.
    fn cancel(&self);
    /// Whether the other side may still take bytes when none come from it any more.
    fn one_way(&self) -> bool {
        false
    }
    /// Nothing more is written. Only for a carrier that goes on [`Carrier::one_way`].
    fn finish(&self) {}
    fn set(&self, _: Setting) {}
    /// The socket it is carried by, if it is one.
    #[cfg_attr(
        not(windows),
        expect(dead_code, reason = "only Windows has sockets here")
    )]
    fn socket(&self) -> Option<usize> {
        None
    }
    /// The other side sees the end. Nothing that was started goes on.
    fn close(&self);
}

/// Bytes that wait, round and round in the same memory. The memory is there while bytes wait or
/// are being put: most connections of most programs are quiet nearly always.
#[derive(Default)]
struct Ring {
    bytes: Option<Box<[MaybeUninit<u8>]>>,
    from: usize,
    length: usize,
}

impl Ring {
    /// Gives the memory back if no bytes wait. Nobody may have a place in it.
    fn rest(&mut self) {
        if self.length == 0 {
            *self = Self::default();
        }
    }

    /// The first of the bytes that wait, as many as lie together.
    fn waiting(&mut self) -> (*mut u8, usize) {
        if self.length == 0 {
            return (ptr::null_mut(), 0);
        }
        let together = self.length.min(ROOM - self.from);
        (self.at(self.from), together)
    }

    /// Where the next bytes go, as much as lies together.
    fn space(&mut self) -> (*mut u8, usize) {
        let end = (self.from + self.length) % ROOM;
        let together = (ROOM - self.length).min(ROOM - end);
        (self.at(end), together)
    }

    fn at(&mut self, offset: usize) -> *mut u8 {
        let bytes = (self.bytes).get_or_insert_with(|| Box::new_uninit_slice(ROOM));
        // SAFETY: an offset into the memory.
        unsafe { bytes.as_mut_ptr().add(offset).cast() }
    }

    fn put(&mut self, count: usize) {
        self.length += count.min(ROOM - self.length);
    }

    fn take(&mut self, count: usize) {
        let count = count.min(self.length);
        self.from = (self.from + count) % ROOM;
        self.length -= count;
    }
}

struct State {
    out: Ring,
    back: Ring,
    reading: bool,
    writing: bool,
    /// The kernel has a place in `out` that it is putting bytes to.
    putting: bool,
    made: bool,
    /// What goes are messages behind their length in two bytes, over something that has no end for
    /// one direction alone: a message of no length says it ([`Links::finish`]).
    messages: bool,
    /// The guest's side sends nothing more.
    finish: bool,
    finished: bool,
    /// Why it ended, as the kernel's error number, when it did not end well. 0 when it did, or
    /// when the kernel has been told.
    error: i32,
    /// This side's address, of a connection that leaves the computer.
    here: Option<SocketAddr>,
    /// The guest's side is done: it ends once what it sent is on its way.
    over: bool,
    ended: bool,
    broken: bool,
    closed: bool,
}

impl State {
    /// Nothing sent goes anywhere any more.
    fn fail(&mut self, error: i32) {
        // What was cancelled because the guest is done is nobody's news.
        if !self.over && !self.broken {
            self.error = error;
        }
        self.broken = true;
    }
}

/// One connection.
struct Link {
    number: u64,
    links: Weak<Shared>,
    carrier: std::sync::OnceLock<Box<dyn Carrier>>,
    state: Mutex<State>,
}

#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "only a host that carries bytes says how it went")
)]
impl Link {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// The host's program answered.
    fn answered(self: &Arc<Self>, carrier: Box<dyn Carrier>) {
        let _ = self.carrier.set(carrier);
        self.reached(None);
    }

    /// The other side answered, and this side's address is `here`.
    fn reached(self: &Arc<Self>, here: Option<SocketAddr>) {
        let mut state = self.state();
        state.made = true;
        state.writing = false;
        state.here = here;
        self.go_on(&mut state);
        drop(state);
        self.tell();
    }

    /// There is no such program, or it takes no one.
    fn refused(&self) {
        let mut state = self.state();
        state.ended = true;
        state.broken = true;
        drop(state);
        self.tell();
    }

    /// The other side of a connection that leaves the computer did not answer.
    fn unreached(self: &Arc<Self>, error: i32) {
        let mut state = self.state();
        state.writing = false;
        state.ended = true;
        state.broken = true;
        state.error = error;
        self.go_on(&mut state);
        drop(state);
        self.tell();
    }

    /// What [`Carrier::read`] or [`Carrier::write`] started did not end well, and nothing goes
    /// either way any more.
    fn failed(self: &Arc<Self>, reads: bool, error: i32) {
        let mut state = self.state();
        if reads {
            state.reading = false;
        } else {
            state.writing = false;
        }
        state.fail(error);
        let other = if reads { state.writing } else { state.reading };
        state.ended = true;
        if let Some(carrier) = self.carrier.get().filter(|_| other) {
            carrier.cancel();
        }
        self.go_on(&mut state);
        drop(state);
        self.tell();
    }

    /// What [`Carrier::read`] started ended: so many bytes are there, 0 for the stream's end.
    fn came(self: &Arc<Self>, count: usize) {
        let mut state = self.state();
        state.reading = false;
        state.back.put(count);
        if count == 0 {
            state.ended = true;
            state.broken |= !(self.carrier.get()).is_some_and(|carrier| carrier.one_way());
        }
        self.go_on(&mut state);
        drop(state);
        self.tell();
    }

    /// There is something to take for a carrier that only [`Carrier::watches`].
    fn stirred(self: &Arc<Self>) {
        let mut state = self.state();
        state.reading = false;
        let (to, room) = state.back.space();
        match self
            .carrier
            .get()
            .map_or(Ok(None), |carrier| carrier.take(to, room))
        {
            Ok(None) => {}
            Ok(Some(0)) => state.ended = true,
            Ok(Some(count)) => state.back.put(count),
            Err(error) => {
                drop(state);
                return self.failed(true, error);
            }
        }
        self.go_on(&mut state);
        drop(state);
        self.tell();
    }

    /// What [`Carrier::write`] started ended: so many bytes went, 0 when none can any more.
    fn went(self: &Arc<Self>, count: usize) {
        let mut state = self.state();
        state.writing = false;
        let was_full = state.out.length == ROOM;
        state.out.take(count);
        if count == 0 {
            state.broken = true;
        }
        let broken = state.broken;
        self.go_on(&mut state);
        drop(state);
        if was_full || broken {
            self.tell();
        }
    }

    /// Starts what there is to do for the connection as it is now.
    fn go_on(self: &Arc<Self>, state: &mut State) {
        let Some(carrier) = self.carrier.get() else {
            return;
        };
        // Nothing is carried yet, and to write is to wait for the other side's answer.
        if !state.made && !state.broken {
            if state.over {
                carrier.cancel();
            }
            return;
        }
        if !state.broken && !state.writing && state.out.length > 0 {
            let (from, length) = state.out.waiting();
            match carrier.write(self, from, length) {
                Ok(()) => state.writing = true,
                Err(error) => state.fail(error),
            }
        }
        let all_went = !state.writing && (state.broken || state.out.length == 0);
        if state.over && all_went && !(state.ended && state.broken) {
            state.ended = true;
            state.broken = true;
            carrier.cancel();
        }
        if state.finish && all_went && !state.broken && !state.finished {
            state.finished = true;
            carrier.finish();
        }
        if !state.ended && !state.reading && state.back.length < ROOM {
            let (to, room) = if carrier.watches() {
                (ptr::null_mut(), 0)
            } else {
                state.back.space()
            };
            match carrier.read(self, to, room) {
                Ok(()) => state.reading = true,
                Err(error) => {
                    state.ended = true;
                    state.fail(error);
                }
            }
        }
        if state.ended && state.broken && !state.reading && !state.writing && !state.closed {
            state.closed = true;
            carrier.close();
        }
        if !state.reading || carrier.watches() {
            state.back.rest();
        }
        if !state.writing && !state.putting {
            state.out.rest();
        }
    }

    /// Has the kernel look at the connection again.
    fn tell(&self) {
        if let Some(links) = self.links.upgrade() {
            links.tell(self.number);
        }
    }
}

pub(crate) struct Shared {
    open: Mutex<(u64, BTreeMap<u64, Arc<Link>>)>,
    news: Mutex<BTreeSet<u64>>,
    raise: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn open(&self) -> MutexGuard<'_, (u64, BTreeMap<u64, Arc<Link>>)> {
        self.open.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// A number no connection had.
    pub(crate) fn number(&self) -> u64 {
        let mut open = self.open();
        open.0 += 1;
        open.0
    }

    /// Has the kernel look at the connection `number`.
    pub(crate) fn tell(&self, number: u64) {
        self.news().insert(number);
        (self.raise)();
    }

    fn news(&self) -> MutexGuard<'_, BTreeSet<u64>> {
        self.news.lock().unwrap_or_else(|held| held.into_inner())
    }
}

/// The connections of one kernel.
pub struct Links {
    programs: Vec<Program>,
    shared: Arc<Shared>,
    datagrams: Datagrams,
    listens: Listens,
}

impl Links {
    /// `raise` is called, on any thread, when [`Links::news`] has something.
    pub fn new(programs: &[Program], raise: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            programs: programs.to_vec(),
            shared: Arc::new(Shared {
                open: Mutex::default(),
                news: Mutex::default(),
                raise: Box::new(raise),
            }),
            datagrams: Datagrams::default(),
            listens: Listens::default(),
        }
    }

    /// What the guest calls the host's program `index`, counted from 0.
    pub fn name(&self, index: usize) -> Option<&str> {
        (self.programs.get(index)).map(|program| program.name.as_str())
    }

    /// Begins a connection to the host's program of that name, and returns its number. Its state
    /// says [`MADE`] when the program answered, and [`ENDED`] without it when none did.
    pub fn open(&self, name: &[u8]) -> io::Result<u64> {
        let program = (self.programs.iter())
            .find(|known| known.name.as_bytes() == name)
            .ok_or(io::ErrorKind::NotFound)?;
        let link = self.begin();
        host::carry(&link, program);
        Ok(link.number)
    }

    /// A connection to whoever has the other end of the host's `pipe`, which is this function's to
    /// close. It is [`MADE`] already. What goes over it are messages behind their length in two
    /// bytes, and one of no length is the last.
    pub fn over(&self, pipe: usize) -> io::Result<u64> {
        let carrier = host::over(pipe)?;
        let link = self.begin();
        link.state().messages = true;
        link.answered(carrier);
        Ok(link.number)
    }

    fn begin(&self) -> Arc<Link> {
        let link = Arc::new(Link {
            number: self.shared.number(),
            links: Arc::downgrade(&self.shared),
            carrier: std::sync::OnceLock::new(),
            state: Mutex::new(State {
                out: Ring::default(),
                back: Ring::default(),
                reading: false,
                writing: false,
                putting: false,
                made: false,
                messages: false,
                finish: false,
                finished: false,
                error: 0,
                here: None,
                over: false,
                ended: false,
                broken: false,
                closed: false,
            }),
        });
        self.shared.open().1.insert(link.number, link.clone());
        link
    }

    /// Begins a TCP connection to `to`, from the address `from` if one is asked for, with the
    /// host's `socket`, and returns its number, or the kernel's error number. The socket is this
    /// function's to close. The state says [`MADE`] when the other side answered, and [`ENDED`]
    /// without it when it did not, with [`Links::error`].
    pub fn connect(
        &self,
        socket: usize,
        from: Option<SocketAddr>,
        to: SocketAddr,
    ) -> Result<u64, i32> {
        let link = self.begin();
        sockets::connect(&link, socket, from, to)
            .map(|()| link.number)
            .inspect_err(|_| {
                self.shared.open().1.remove(&link.number);
            })
    }

    /// Has the host's `socket` be at `at`, where nobody else is then, and returns a number as for
    /// a connection. With port 0 the host chooses one; [`Links::here`] says. With `ipv6_alone` an
    /// address that stands for all is not for IPv4 as well. The socket is this function's to
    /// close.
    pub fn bind(&self, socket: usize, at: SocketAddr, ipv6_alone: bool) -> Result<u64, i32> {
        self.listens.bind(&self.shared, socket, at, ipv6_alone)
    }

    /// Whether the sockets given to [`Links::listen`] and [`Links::accept`] for `place` are to be
    /// for IPv6. `None` when there is no such place.
    pub fn ipv6(&self, place: u64) -> Option<bool> {
        self.listens.ipv6(place)
    }

    /// Others can connect to `place` from now on, of whom the host keeps `backlog`. The first one
    /// gets the host's `socket`, which is this function's to close.
    pub fn listen(&self, place: u64, socket: usize, backlog: i32) -> Result<(), i32> {
        let listens = self.listens.listen(place, backlog);
        // Without a socket given, it is closed.
        self.listens.provide(place, socket).and(listens)
    }

    /// The connection of who came to `place`, and whose it is. The next one gets the host's
    /// `socket`, which is this function's to close. [`crate::listens::AGAIN`] when nobody came,
    /// which the state says by [`BYTES`], and [`crate::listens::WENT`] when they left again.
    pub fn accept(&self, place: u64, socket: usize) -> Result<(u64, SocketAddr), i32> {
        let came = self.listens.take(place);
        // What is wrong with it is heard of when the next one is asked for.
        let _ = self.listens.provide(place, socket);
        let link = self.begin();
        came.and_then(|came| sockets::accepted(&link, came))
            .map(|peer| (link.number, peer))
            .inspect_err(|_| {
                self.shared.open().1.remove(&link.number);
            })
    }

    /// Has the host's `socket` send and take datagrams at `at`, and returns a number as for a
    /// connection. The host chooses the port when `at` has none, or when it has given that one
    /// away and the socket is not `wanted` with that one alone; [`Links::here`] says. The socket
    /// is this function's to close.
    pub fn datagrams(&self, socket: usize, at: SocketAddr, wanted: Wanted) -> Result<u64, i32> {
        self.datagrams.open(&self.shared, socket, at, wanted)
    }

    /// Datagrams come from `to` alone and go there when no one else is named. `None`: from
    /// anyone again.
    pub fn peer(&self, link: u64, to: Option<SocketAddr>) -> Result<(), i32> {
        self.datagrams.peer(link, to)
    }

    /// Sends one datagram, or says why not as the kernel's error number:
    /// [`crate::datagrams::AGAIN`] while the host takes no more. The state says [`SPACE`] when
    /// it does.
    pub fn send(&self, link: u64, to: Option<SocketAddr>, bytes: &[u8]) -> Result<(), i32> {
        self.datagrams.send(link, to, bytes)
    }

    /// The socket for datagrams hears what is sent to `group` on the host's network of that number
    /// from here on, or not any more.
    pub fn group(&self, link: u64, group: IpAddr, network: u32, join: bool) -> Result<(), i32> {
        self.datagrams.group(link, group, network, join)
    }

    /// Takes the next datagram: how long it is and whose. [`crate::datagrams::AGAIN`] when there
    /// is none. Only who heard that is told of the next.
    pub fn receive(&self, link: u64, to: &mut [u8]) -> Result<(usize, SocketAddr), i32> {
        self.datagrams.receive(link, to)
    }

    /// Why the connection ended when it did not end well, as the kernel's error number, and 0
    /// from then on.
    pub fn error(&self, link: u64) -> i32 {
        self.link(link)
            .map_or(0, |link| std::mem::take(&mut link.state().error))
    }

    /// This side's address of a connection that leaves the computer, once it is made.
    pub fn here(&self, link: u64) -> Option<SocketAddr> {
        match self.link(link) {
            Some(link) => link.state().here,
            None => (self.datagrams.here(link)).or_else(|| self.listens.here(link)),
        }
    }

    /// How many bytes came and were not taken, and how many were sent and have not gone.
    pub fn counts(&self, link: u64) -> (usize, usize) {
        self.link(link).map_or((0, 0), |link| {
            let state = link.state();
            (state.back.length, state.out.length)
        })
    }

    pub fn set(&self, link: u64, setting: Setting) {
        match self.link(link) {
            Some(link) => {
                if let Some(carrier) = link.carrier.get() {
                    carrier.set(setting);
                }
            }
            None => self.datagrams.set(link, setting),
        }
    }

    /// The guest's side sends nothing more, and still takes what comes. The other side sees the
    /// end after what was sent.
    pub fn finish(&self, link: u64) {
        if let Some(link) = self.link(link) {
            let mut state = link.state();
            if state.messages && !state.finish && state.out.length + 2 <= ROOM {
                for _ in 0..2 {
                    let (end, _) = state.out.space();
                    // SAFETY: there is room for it, and only this puts bytes now.
                    unsafe { end.write(0) };
                    state.out.put(1);
                }
            }
            state.finish = true;
            link.go_on(&mut state);
        }
    }

    fn link(&self, link: u64) -> Option<Arc<Link>> {
        self.shared.open().1.get(&link).cloned()
    }

    /// [`BYTES`], [`SPACE`], [`MADE`], [`ENDED`] and [`BROKEN`], those that hold.
    pub fn state(&self, link: u64) -> u64 {
        let Some(link) = self.link(link) else {
            return match self.listens.ipv6(link) {
                Some(_) => self.listens.state(link),
                None => self.datagrams.state(link),
            };
        };
        let state = link.state();
        [
            (state.back.length > 0, BYTES),
            (state.out.length < ROOM, SPACE),
            (state.made, MADE),
            (state.ended, ENDED),
            (state.broken, BROKEN),
        ]
        .into_iter()
        .filter_map(|(holds, bit)| holds.then_some(bit))
        .sum()
    }

    /// Where to put bytes to be sent, and how many. Where there is room, [`Links::sent`] says
    /// how many were put, also when it is none; until then nobody else touches that memory.
    pub fn space(&self, link: u64) -> (*mut u8, usize) {
        (self.link(link)).map_or((ptr::null_mut(), 0), |link| {
            let mut state = link.state();
            if state.out.length == ROOM {
                return (ptr::null_mut(), 0);
            }
            state.putting = true;
            state.out.space()
        })
    }

    pub fn sent(&self, link: u64, count: usize) {
        if let Some(link) = self.link(link) {
            let mut state = link.state();
            state.putting = false;
            state.out.put(count);
            link.go_on(&mut state);
        }
    }

    /// Where bytes that came are, and how many. They stay until [`Links::taken`].
    pub fn waiting(&self, link: u64) -> (*const u8, usize) {
        (self.link(link)).map_or((ptr::null(), 0), |link| {
            let (at, length) = link.state().back.waiting();
            (at.cast_const(), length)
        })
    }

    pub fn taken(&self, link: u64, count: usize) {
        if let Some(link) = self.link(link) {
            let mut state = link.state();
            state.back.take(count);
            link.go_on(&mut state);
        }
    }

    /// The guest's side sends nothing more and takes nothing more. What it sent still goes, and
    /// then the host's program sees the end.
    pub fn end(&self, link: u64) {
        if let Some(link) = self.link(link) {
            let mut state = link.state();
            state.over = true;
            link.go_on(&mut state);
        }
    }

    /// As [`Links::end`], and the number means nothing any more.
    pub fn close(&self, link: u64) {
        self.end(link);
        self.datagrams.close(link);
        self.listens.close(link);
        self.shared.open().1.remove(&link);
        self.shared.news().remove(&link);
    }

    /// Takes the numbers of connections to look at again, as many as fit; how many.
    pub fn news(&self, links: &mut [u64]) -> usize {
        let mut news = self.shared.news();
        let mut count = 0;
        for slot in links {
            let Some(link) = news.pop_first() else { break };
            *slot = link;
            count += 1;
        }
        count
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        // The guest is gone, so nobody takes what comes or waits for what went.
        let open = std::mem::take(&mut self.shared.open().1);
        for link in open.into_values() {
            let mut state = link.state();
            state.over = true;
            state.broken = true;
            link.go_on(&mut state);
            if let Some(carrier) = link.carrier.get() {
                carrier.cancel();
            }
        }
    }
}
