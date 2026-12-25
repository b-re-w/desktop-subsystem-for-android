//! The places where a guest waits for connections from other computers and from programs of the
//! host.
//!
//! A program of the guest that takes an address for its socket takes it of the host too, so that
//! both agree on who has the port. When it listens, the host does, with the host process of that
//! program: to the host's firewall it is the program that others connect to. The host keeps who
//! comes, and gets each one a socket that was made for it before: the next one's, which a guest
//! process makes while it asks for the one that came.

use crate::apart::{
    self, locked, Asks, At, Follower, How, Later, Need, Now, Owned, Parts, Several, IN_USE,
    NO_SOCKET, WANTED,
};
use crate::links::{Shared, BROKEN, BYTES, ENDED};
use crate::localhost::{self, Applies, Localhost, Opens, Owner, Rule};
use crate::networks::Network;
use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

#[cfg(windows)]
#[path = "listens.mingw.rs"]
mod host;
#[cfg(unix)]
#[path = "listens.posix.rs"]
mod host;
#[cfg(not(any(windows, unix)))]
mod host {
    //! No guest process runs on these hosts yet, so there is no socket of one.
    use super::{Place, SocketAddr};
    use std::sync::Arc;

    pub(super) enum Socket {}

    impl Socket {
        pub(super) fn new(
            _: usize,
            _: SocketAddr,
            _: bool,
            _: super::How,
        ) -> Result<(Self, SocketAddr, bool), i32> {
            Err(super::UNREACHABLE)
        }
        pub(super) fn listening(_: usize) -> Result<(Self, SocketAddr), i32> {
            Err(super::UNREACHABLE)
        }
        pub(super) fn listen(&self, _: i32) -> Result<(), i32> {
            match *self {}
        }
        pub(super) fn wait(&self, _: &Arc<Place>, _: &Next) -> Result<(), i32> {
            match *self {}
        }
        pub(super) fn abandon(&self) {
            match *self {}
        }
        pub(super) fn close(&self) {
            match *self {}
        }
    }

    /// Nobody comes here, so nobody needs a socket made before.
    pub(super) const GIVEN: bool = false;

    pub(super) struct Next;

    impl Next {
        pub(super) fn new(_: Option<usize>, _: &Socket) -> Option<Self> {
            Some(Self)
        }
        pub(super) fn give(self) -> Option<usize> {
            None
        }
    }
}

/// The kernel's error number for a network that cannot be reached (`ENETUNREACH`).
#[cfg_attr(
    any(windows, unix),
    expect(dead_code, reason = "the host says why itself")
)]
const UNREACHABLE: i32 = 101;
/// The kernel's error number for what cannot be done without waiting (`EAGAIN`).
pub const AGAIN: i32 = 11;
/// The kernel's error number for who came and went before the guest asked (`ECONNABORTED`).
pub const WENT: i32 = 103;
/// The kernel's error number for a socket that is not there (`EBADF`).
const GONE: i32 = 9;

/// Where the host's programs reach a listener of the guest's at localhost
/// ([`crate::localhost`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtLocalhost {
    /// No rule opens it, or the host gave no socket for it and said why.
    Not,
    /// At this port of the host's.
    At(u16),
    /// The rule opens it at this port, which another program has at one of its addresses: one of the
    /// host's, or one of the guest's that had it first.
    Taken(u16),
}

/// Where a program of the guest listens for connections, on the host as in the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listening {
    pub port: u16,
    /// The guest's number for the user the program is one of. Each app of Android's has its own.
    pub user: u32,
    /// Whether localhost is among its addresses, so that a rule may open it there. It is not when it
    /// listens at an address of a network alone.
    pub for_localhost: bool,
    pub localhost: AtLocalhost,
    pub program: Program,
}

/// Which program of the guest listens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    /// The control group right below the root that it is in; empty for the root itself. Each
    /// distribution of Linux has its own, where the users of all have the same numbers.
    pub group: String,
    /// What the kernel calls it. It chooses that itself, so it is for showing alone.
    pub name: String,
}

/// What hears where the guest's programs listen.
#[derive(Clone)]
pub struct Told(Arc<dyn Fn(Vec<Listening>) + Send + Sync>);

impl Told {
    pub fn new(hears: impl Fn(Vec<Listening>) + Send + Sync + 'static) -> Told {
        Told(Arc::new(hears))
    }
}

impl std::fmt::Debug for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Told")
    }
}

struct State {
    /// The socket for whoever comes next, or for who came.
    next: Option<host::Next>,
    /// The host tells of who comes next.
    waiting: bool,
    came: bool,
    /// Why nobody can come, as the kernel's error number, until the guest has heard of it. There
    /// is no `next` then.
    error: i32,
    over: bool,
    closed: bool,
    /// Others can connect to it.
    listening: bool,
    /// A guest process was asked for the socket for whoever comes next, and has not answered.
    asked: bool,
    /// Whose program it is, once the kernel said.
    user: Option<u32>,
    program: Program,
}

/// One such place.
struct Place {
    number: u64,
    links: Weak<Shared>,
    socket: host::Socket,
    here: SocketAddr,
    state: Mutex<State>,
    /// The guest's socket that this is one of several for.
    whose: Option<Weak<Apart>>,
}

#[cfg_attr(
    not(any(windows, unix)),
    expect(dead_code, reason = "only a host with sockets says who came")
)]
impl Place {
    /// A place whose socket is `socket`, and whether that shows that no other program has the port at
    /// every address.
    fn new(
        number: u64,
        links: &Weak<Shared>,
        socket: usize,
        at: SocketAddr,
        ipv6_alone: bool,
        whose: Option<Weak<Apart>>,
    ) -> Result<(Arc<Self>, bool), i32> {
        let how = How {
            one_of_all: whose.is_some(),
            ..How::default()
        };
        let (socket, here, nobody_has_all) = host::Socket::new(socket, at, ipv6_alone, how)?;
        let place = Self::of(number, links, (socket, here), false, whose);
        Ok((place, nobody_has_all))
    }

    /// One of several, whose `socket` listens already.
    fn at_localhost(asks: &Asks, socket: usize, whose: Weak<Apart>) -> Result<Arc<Self>, i32> {
        let made = host::Socket::listening(socket)?;
        Ok(Self::of(asks.number, &asks.links, made, true, Some(whose)))
    }

    fn of(
        number: u64,
        links: &Weak<Shared>,
        (socket, here): (host::Socket, SocketAddr),
        listening: bool,
        whose: Option<Weak<Apart>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            number,
            links: links.clone(),
            socket,
            here,
            state: Mutex::new(State {
                next: None,
                waiting: false,
                came: false,
                error: 0,
                over: false,
                closed: false,
                listening,
                asked: false,
                user: None,
                program: Program::default(),
            }),
            whose,
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Somebody came and has the socket, or it did not end well.
    fn came(self: &Arc<Self>, well: bool) {
        let mut state = self.state();
        state.waiting = false;
        state.came = well;
        if !well {
            state.error = WENT;
            state.next = None;
        }
        match self.whose.as_ref().filter(|_| !state.over) {
            Some(apart) => {
                let who = Self::taken(&mut state);
                drop(state);
                if let Some(apart) = apart.upgrade() {
                    apart.came(self, who.map(Owned::of));
                }
            }
            None => self.settle(state),
        }
    }

    /// The socket of who came, which is the caller's to close.
    fn taken(state: &mut State) -> Result<usize, i32> {
        if state.error != 0 {
            return Err(std::mem::take(&mut state.error));
        }
        if !std::mem::take(&mut state.came) {
            return Err(AGAIN);
        }
        state.next.take().and_then(host::Next::give).ok_or(AGAIN)
    }

    /// Has whoever comes next get `socket` ([`Listens::provide`]).
    fn provide(self: &Arc<Self>, socket: Option<usize>) -> Result<(), i32> {
        let next = host::Next::new(socket, &self.socket).ok_or(GONE)?;
        let mut state = self.state();
        if state.next.is_some() || state.over {
            return Ok(());
        }
        if let Err(error) = self.socket.wait(self, &next) {
            // One of several has nothing to tell of: the guest has the others.
            if self.whose.is_none() {
                state.error = error;
                self.settle(state);
            }
            return Err(error);
        }
        state.waiting = true;
        state.next = Some(next);
        Ok(())
    }

    fn settle(&self, mut state: MutexGuard<'_, State>) {
        if !state.over {
            let news = state.came || state.error != 0;
            drop(state);
            if let Some(links) = self.links.upgrade().filter(|_| news) {
                links.tell(self.number);
            }
        } else if !state.waiting && !state.closed {
            state.closed = true;
            state.next = None;
            self.socket.close();
        }
    }

    fn end(&self) {
        let mut state = self.state();
        state.over = true;
        self.socket.abandon();
        self.settle(state);
    }
}

/// Who came to any of several sockets, in the order in which the host said so.
#[derive(Default)]
struct Queue {
    came: VecDeque<Result<Owned, i32>>,
    /// How many the guest wants kept, once it listens.
    backlog: Option<i32>,
    /// A socket is missing that may be had now.
    missing: bool,
    over: bool,
    user: Option<u32>,
    program: Program,
}

impl Queue {
    fn has_room(&self) -> bool {
        self.has_room_after(0)
    }

    /// Whether there is room for one more once the guest took `taken`.
    fn has_room_after(&self, taken: usize) -> bool {
        let backlog = self.backlog.unwrap_or(0);
        self.came.len() < usize::try_from(backlog).unwrap_or(0).max(1) + taken
    }
}

/// Places, each with the socket for who comes next or why there is none.
type Nexts = Vec<(Arc<Place>, Result<Owned, i32>)>;

/// One socket of the guest's for every address, with one of the host's for each ([`crate::apart`]).
/// Each has a queue of its own at the host, as long as the guest asked for, and who comes is taken
/// from there at once, so that the guest has them in the order in which they came.
struct Apart {
    this: Weak<Self>,
    asks: Asks,
    /// Nobody waits for a process with that held.
    parts: Mutex<Parts<Arc<Place>>>,
    queue: Mutex<Queue>,
    /// What became of it at localhost, where a rule says which of its parts are there. Without one
    /// they are as those of a network.
    ruled: Option<Mutex<Ruled>>,
}

/// What the rule said last, and what the host did.
#[derive(Default)]
struct Ruled {
    port: Option<u16>,
    refused: Vec<(SocketAddr, i32)>,
}

impl Several for Apart {
    fn this(&self) -> Weak<Self> {
        self.this.clone()
    }

    fn asks(&self) -> &Asks {
        &self.asks
    }

    fn missing(&self, networks: &[Network]) -> Vec<At> {
        let mut parts = locked(&self.parts);
        if locked(&self.queue).over {
            return Vec::new();
        }
        parts.keep(|_, place| !place.state().over, |_| {});
        let mut wanted = self.asks.addresses(networks);
        if self.ruled.is_some() {
            wanted.retain(|it| !it.at.ip().is_loopback());
            let there = parts.iter().map(|it| it.0);
            wanted.extend(there.filter(|it| it.need == Need::Localhost));
        }
        parts.missing(wanted, |place| place.end())
    }

    fn have(&self, at: &At, socket: Owned, _: &mut Vec<At>, _: bool) -> Result<bool, i32> {
        let mut parts = locked(&self.parts);
        let backlog = {
            let queue = locked(&self.queue);
            if queue.over || parts.has(at) {
                return Ok(false);
            }
            queue.backlog
        };
        let (place, nobody_has_all) = Place::new(
            self.asks.number,
            &self.asks.links,
            socket.give(),
            at.at,
            true,
            Some(self.this.clone()),
        )
        .map_err(apart::refusal)?;
        if let Some(backlog) = backlog {
            place.socket.listen(backlog)?;
        }
        parts.push(*at, place.clone());
        drop(parts);
        if backlog.is_some() {
            self.wait(&place);
        }
        Ok(nobody_has_all)
    }

    fn lacks(&self) {
        locked(&self.queue).missing = true;
    }

    /// The process that was to make the sockets for who comes next may have been gone.
    fn adopted(&self, later: &Later, new: bool) {
        if locked(&self.queue).backlog.is_some() {
            for place in self.places() {
                self.wait_with(&place, later, new);
            }
        }
    }
}

impl Apart {
    fn new(
        links: &Arc<Shared>,
        at: SocketAddr,
        ipv6_alone: bool,
        later: Later,
        ruled: bool,
    ) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            this: this.clone(),
            asks: Asks::new(links, at, ipv6_alone, How::default(), later),
            parts: Mutex::default(),
            queue: Mutex::default(),
            ruled: ruled.then(Mutex::default),
        })
    }

    /// Whose it is and the port `rule` has it at, when it is one that listens and has a rule.
    fn ruled_by(&self, rule: &dyn Rule) -> Option<(Owner, Option<u16>)> {
        self.ruled.as_ref()?;
        let owner = {
            let queue = locked(&self.queue);
            queue.backlog?;
            let group = queue.program.group.clone();
            Owner {
                user: queue.user?,
                group,
            }
        };
        let port = rule.port(&owner, self.asks.at).filter(|&port| port != 0);
        Some((owner, port))
    }

    /// Whether the host's programs reach it at an address of localhost.
    fn is_at_localhost(&self) -> bool {
        let parts = locked(&self.parts);
        let mut there = parts.iter().filter(|it| it.0.need == Need::Localhost);
        there.any(|it| !it.1.state().over)
    }

    fn localhost(&self) -> AtLocalhost {
        let Some(ruled) = &self.ruled else {
            return AtLocalhost::Not;
        };
        let (port, taken) = {
            let ruled = locked(ruled);
            let taken = ruled.refused.iter().any(|it| it.1 == IN_USE);
            (ruled.port, taken)
        };
        match port {
            Some(port) if taken => AtLocalhost::Taken(port),
            Some(port) if self.is_at_localhost() => AtLocalhost::At(port),
            _ => AtLocalhost::Not,
        }
    }

    /// Nobody comes at localhost any more but to `port`.
    fn leave_localhost(&self, port: Option<u16>) {
        locked(&self.parts).keep(
            |at, place| {
                let stays = Some(at.at.port()) == port && !place.state().over;
                at.need != Need::Localhost || stays
            },
            |place| place.end(),
        );
        if let (Some(ruled), None) = (&self.ruled, port) {
            *locked(ruled) = Ruled::default();
        }
    }

    /// Has the host's programs come to `port` at localhost, unless it is `taken` by another of the
    /// guest's.
    fn come_to_localhost(&self, port: u16, taken: bool, opens: &dyn Opens) {
        let here = self.asks.at;
        let alone = here.ip().to_canonical().is_loopback() || here.port() != port;
        let mut refused = Vec::new();
        for ip in self.asks.localhost() {
            let at = At {
                at: SocketAddr::new(*ip, port),
                need: Need::Localhost,
                network: 0,
            };
            if locked(&self.parts).has(&at) {
                continue;
            }
            let socket = match taken {
                true => Err(IN_USE),
                false => opens.open(at.at, alone),
            };
            if let Err(error) = socket.and_then(|socket| self.has_at_localhost(at, socket)) {
                refused.push((at.at, error));
            }
        }
        let Some(ruled) = &self.ruled else {
            return;
        };
        let mut ruled = locked(ruled);
        for it in refused.iter().filter(|it| !ruled.refused.contains(it)) {
            localhost::say_refused(here.port(), it.0, it.1);
        }
        *ruled = Ruled {
            port: Some(port),
            refused,
        };
    }

    fn has_at_localhost(&self, at: At, socket: usize) -> Result<(), i32> {
        let place = Place::at_localhost(&self.asks, socket, self.this.clone())?;
        let mut parts = locked(&self.parts);
        if locked(&self.queue).backlog.is_none() {
            // The guest gave it up meanwhile.
            place.end();
            return Ok(());
        }
        parts.push(at, place.clone());
        drop(parts);
        self.wait(&place);
        Ok(())
    }

    fn places(&self) -> Vec<Arc<Place>> {
        let parts = locked(&self.parts);
        parts.iter().map(|it| it.1.clone()).collect()
    }

    /// The sockets for who comes next to each place that has none, which `now` gives, also where a
    /// process was asked for one and has not answered. `taken` of who came are the guest's by then.
    /// `None` when they are made otherwise. Nothing is done yet, so this may be asked again after
    /// [`WANTED`].
    fn nexts(&self, now: Option<&Now>, taken: usize) -> Result<Option<Nexts>, i32> {
        let Some(now) = now.filter(|_| host::GIVEN) else {
            return Ok(None);
        };
        let mut places = self.places();
        let room = locked(&self.queue).has_room_after(taken);
        places.retain(|place| {
            let state = place.state();
            room && state.next.is_none() && !state.over
        });
        let made = apart::all_of(now, places.iter().map(|it| it.here.is_ipv6()))?;
        Ok(Some(places.into_iter().zip(made).collect()))
    }

    /// Has the host tell who comes next to each, with `nexts` for them ([`Self::nexts`]).
    fn wait_at_each(&self, nexts: Option<Nexts>) {
        let Some(nexts) = nexts else {
            return self.places().iter().for_each(|place| self.wait(place));
        };
        for (place, made) in nexts {
            match made {
                Ok(socket) => self.provide(&place, Some(socket.give())),
                Err(_) => self.lacks(),
            }
        }
    }

    /// Has the host tell who comes next to `place`, unless as many wait here as the guest wants kept:
    /// the host keeps the others then.
    fn wait(&self, place: &Arc<Place>) {
        self.wait_with(place, &self.asks.later(), false);
    }

    /// With `anyway` also where another process was asked and has not answered.
    fn wait_with(&self, place: &Arc<Place>, later: &Later, anyway: bool) {
        if !locked(&self.queue).has_room() {
            return;
        }
        {
            let mut state = place.state();
            if state.next.is_some() || state.over || (state.asked && !anyway) {
                return;
            }
            state.asked = host::GIVEN;
        }
        if !host::GIVEN {
            return self.provide(place, None);
        }
        // This may be the host's thread that says who came, which is not to wait for a process.
        let (who, there) = (self.this.clone(), Arc::downgrade(place));
        later(
            place.here.is_ipv6(),
            Box::new(move |made| {
                let made = made.map(Owned::of);
                if let (Some(apart), Some(place)) = (who.upgrade(), there.upgrade()) {
                    apart.given(&place, made);
                }
            }),
        );
    }

    /// The process answered for `place`.
    fn given(&self, place: &Arc<Place>, made: std::io::Result<Owned>) {
        let lacks = {
            let mut state = place.state();
            state.asked = false;
            state.next.is_none() && !state.over
        };
        match made {
            Ok(socket) => self.provide(place, Some(socket.give())),
            Err(why) => {
                if lacks && !self.asks.lost(&why) {
                    self.lacks();
                }
            }
        }
    }

    fn provide(&self, place: &Arc<Place>, socket: Option<usize>) {
        // The host does not have that address any more. It is had again for the next that asks who
        // came.
        if place.provide(socket).is_err() {
            place.end();
            self.lacks();
        }
    }

    /// Somebody came to `place`, or was gone again.
    fn came(&self, place: &Arc<Place>, who: Result<Owned, i32>) {
        let well = who.is_ok();
        {
            let mut queue = locked(&self.queue);
            if queue.over || queue.backlog.is_none() {
                return;
            }
            queue.came.push_back(who);
        }
        // When the host cannot say who came, it is asked again once the guest has heard of it.
        if well {
            self.wait(place);
        }
        if let Some(links) = self.asks.links.upgrade() {
            links.tell(self.asks.number);
        }
    }

    fn listen(&self, backlog: i32, now: Option<&Now>) -> Result<(), i32> {
        let (missing, before) = {
            let mut queue = locked(&self.queue);
            let before = queue.backlog.replace(backlog);
            (std::mem::take(&mut queue.missing), before)
        };
        let mut done = match now {
            Some(now) if missing => apart::fill(self, now, true),
            // The kernel did not know the socket yet when the networks changed.
            Some(now) if self.asks.is_behind() => apart::fill(self, now, false),
            None if missing => Err(NO_SOCKET),
            _ => Ok(()),
        };
        if done == Err(WANTED) && !missing {
            // Those that listen go on as they did until this is asked again.
            locked(&self.queue).backlog = before;
            return done;
        }
        let mut parts = locked(&self.parts);
        for (at, place) in parts.iter() {
            if done.is_err() {
                break;
            }
            // It came to be there by listening.
            if place.state().listening {
                continue;
            }
            if let Err(error) = place.socket.listen(backlog) {
                match at.need {
                    Need::Network => done = Err(error),
                    _ => place.end(),
                }
            }
        }
        if done.is_ok() {
            drop(parts);
            // They listen by now. When this is asked again for these, it finds them so.
            self.wait_at_each(self.nexts(now, 0)?);
            return Ok(());
        }
        // Nobody is to come to a socket whose program was told that it does not listen. The
        // addresses are asked for again when it tries again.
        for place in parts.drain() {
            place.end();
        }
        let mut queue = locked(&self.queue);
        queue.backlog = None;
        queue.missing = true;
        queue.came.clear();
        done
    }

    fn take(&self, now: Option<&Now>) -> Result<usize, i32> {
        let missing = std::mem::take(&mut locked(&self.queue).missing);
        match now {
            Some(now) if missing || self.asks.is_behind() => {
                if apart::fill(self, now, false) == Err(WANTED) {
                    locked(&self.queue).missing |= missing;
                    return Err(WANTED);
                }
            }
            None if missing => apart::follow(self, true),
            _ => {}
        }
        // Who came stays until all is there, for whoever asks next.
        let nexts = self.nexts(now, 1)?;
        let came = locked(&self.queue).came.pop_front();
        self.wait_at_each(nexts);
        came.unwrap_or(Err(AGAIN)).map(Owned::give)
    }

    fn end(&self) {
        {
            let mut queue = locked(&self.queue);
            queue.over = true;
            queue.backlog = None;
            queue.came.clear();
        }
        for place in locked(&self.parts).drain() {
            place.end();
        }
    }
}

/// What the guest has as one socket.
#[derive(Clone)]
enum Held {
    One(Arc<Place>),
    Apart(Arc<Apart>),
}

impl Held {
    fn end(&self) {
        match self {
            Self::One(place) => place.end(),
            Self::Apart(apart) => apart.end(),
        }
    }

    fn here(&self) -> SocketAddr {
        match self {
            Self::One(place) => place.here,
            Self::Apart(apart) => apart.asks.at,
        }
    }

    /// Where a program listens, once it does and the kernel said whose it is.
    fn listening(&self) -> Option<Listening> {
        let (user, program, there) = match self {
            Self::One(place) => {
                let state = place.state();
                let user = state.user.filter(|_| state.listening);
                (user?, state.program.clone(), AtLocalhost::Not)
            }
            Self::Apart(apart) => {
                let (user, program) = {
                    let queue = locked(&apart.queue);
                    let user = queue.user.filter(|_| queue.backlog.is_some());
                    (user?, queue.program.clone())
                };
                (user, program, apart.localhost())
            }
        };
        Some(Listening {
            port: self.here().port(),
            user,
            for_localhost: !localhost::addresses(self.here().ip(), false).is_empty(),
            localhost: there,
            program,
        })
    }

    /// Whether others can connect to it.
    fn listens(&self) -> bool {
        match self {
            Self::One(place) => place.state().listening,
            Self::Apart(apart) => locked(&apart.queue).backlog.is_some(),
        }
    }
}

/// The places of one kernel.
#[derive(Default)]
pub(crate) struct Listens {
    places: Mutex<BTreeMap<u64, Held>>,
    /// Held while it is told, so that whoever changed something last is heard last.
    told: OnceLock<Mutex<Told>>,
    localhost: OnceLock<Localhost>,
    /// Held while the rule is applied, so that the last one is what holds.
    applying: Mutex<()>,
}

impl Applies for Listens {
    fn apply(&self) {
        if self.open() {
            self.say();
        }
    }
}

impl Listens {
    fn places(&self) -> MutexGuard<'_, BTreeMap<u64, Held>> {
        locked(&self.places)
    }

    pub(crate) fn tell(&self, told: Told) {
        let _ = self.told.set(Mutex::new(told));
    }

    /// Has the host's programs reach those that listen at localhost as `localhost` says.
    pub(crate) fn at_localhost(self: &Arc<Self>, localhost: Localhost) {
        let who: Weak<Self> = Arc::downgrade(self);
        localhost.rules.follow(who);
        let _ = self.localhost.set(localhost);
    }

    /// Whether a rule says who reaches a listener at `at` at localhost.
    pub(crate) fn is_ruled(&self, at: SocketAddr, ipv6_alone: bool) -> bool {
        let there = localhost::addresses(at.ip(), ipv6_alone);
        self.localhost.get().is_some() && at.port() != 0 && !there.is_empty()
    }

    /// Has each that listens be at localhost where the rule says now. Whether that changed anything.
    /// The first to have a port keeps it from those of others, and the oldest of those has it next.
    fn open(&self) -> bool {
        let Some(localhost) = self.localhost.get() else {
            return false;
        };
        let _one = locked(&self.applying);
        let rule = localhost.rules.now();
        let aparts: Vec<_> = (self.places().values())
            .filter_map(|it| match it {
                Held::Apart(apart) => Some(apart.clone()),
                Held::One(_) => None,
            })
            .collect();
        let ruled: Vec<_> = (aparts.iter())
            .filter_map(|it| Some((it, it.ruled_by(&*rule)?)))
            .map(|(it, (owner, port))| (it, owner, port, it.localhost()))
            .collect();
        for (it, _, port, _) in &ruled {
            it.leave_localhost(*port);
        }
        let mut has: Vec<_> = (ruled.iter())
            .filter(|it| it.0.is_at_localhost())
            .map(|it| (it.2, &it.1))
            .collect();
        for (it, owner, port, _) in &ruled {
            let Some(wanted) = *port else {
                continue;
            };
            let taken = has.iter().any(|had| had.0 == *port && had.1 != owner);
            it.come_to_localhost(wanted, taken, &*localhost.opens);
            if it.is_at_localhost() {
                has.push((*port, owner));
            }
        }
        ruled.iter().any(|it| it.0.localhost() != it.3)
    }

    /// Says where programs listen now.
    fn say(&self) {
        let Some(told) = self.told.get() else {
            return;
        };
        let told = locked(told);
        let listening = self.places().values().filter_map(Held::listening).collect();
        (told.0)(listening);
    }

    pub(crate) fn of_user(&self, number: u64, user: u32) {
        match self.place(number) {
            Some(Held::One(place)) => place.state().user = Some(user),
            Some(Held::Apart(apart)) => locked(&apart.queue).user = Some(user),
            None => {}
        }
    }

    pub(crate) fn of_program(&self, number: u64, group: &str, name: &str) {
        let program = Program {
            group: group.to_owned(),
            name: name.to_owned(),
        };
        match self.place(number) {
            Some(Held::One(place)) => place.state().program = program,
            Some(Held::Apart(apart)) => locked(&apart.queue).program = program,
            None => {}
        }
    }

    fn place(&self, number: u64) -> Option<Held> {
        self.places().get(&number).cloned()
    }

    pub(crate) fn bind(
        &self,
        links: &Arc<Shared>,
        socket: usize,
        at: SocketAddr,
        ipv6_alone: bool,
    ) -> Result<u64, i32> {
        let weak = Arc::downgrade(links);
        let (place, _) = Place::new(links.number(), &weak, socket, at, ipv6_alone, None)?;
        let number = place.number;
        self.places().insert(number, Held::One(place));
        Ok(number)
    }

    /// As [`Self::bind`], with a socket that `now` makes at each address for `at`, which stands for
    /// all ([`crate::apart`]), and `later` for those that come.
    pub(crate) fn bind_apart(
        &self,
        links: &Arc<Shared>,
        at: SocketAddr,
        ipv6_alone: bool,
        now: &Now,
        later: Later,
    ) -> Result<u64, i32> {
        let ruled = self.is_ruled(at, ipv6_alone);
        let apart = Apart::new(links, at, ipv6_alone, later, ruled);
        // The rule alone says where one is that no network is for.
        if !(ruled && at.ip().to_canonical().is_loopback()) {
            // Before that, so that no change is missed.
            let follower: Weak<Apart> = Arc::downgrade(&apart);
            links.follow(follower);
            apart::fill(&*apart, now, true).inspect_err(|_| apart.end())?;
        }
        let number = apart.asks.number;
        self.places().insert(number, Held::Apart(apart));
        Ok(number)
    }

    /// Whether the place has a socket for each address, which the process of `later` makes from now
    /// on: the one that asks now. None is given to [`Self::provide`] for it.
    pub(crate) fn makes(&self, number: u64, later: impl FnOnce() -> Option<Later>) -> bool {
        let Some(Held::Apart(apart)) = self.place(number) else {
            return false;
        };
        if let Some(later) = later() {
            apart.asks.made_by(later);
        }
        true
    }

    /// The place as one with a socket for each address, if it is.
    pub(crate) fn apart(&self, number: u64) -> Option<Arc<dyn Follower>> {
        match self.place(number)? {
            Held::Apart(apart) => Some(apart),
            Held::One(_) => None,
        }
    }

    /// Whether sockets of the place are for IPv6. `None` when there is no such place.
    pub(crate) fn ipv6(&self, number: u64) -> Option<bool> {
        Some(self.place(number)?.here().is_ipv6())
    }

    /// What is missing of one with a socket for each address, `now` makes.
    pub(crate) fn listen(&self, number: u64, backlog: i32, now: Option<&Now>) -> Result<(), i32> {
        let place = self.place(number).ok_or(GONE)?;
        let listened = place.listens();
        let done = match &place {
            Held::One(place) => {
                place.socket.listen(backlog)?;
                place.state().listening = true;
                Ok(())
            }
            Held::Apart(apart) => apart.listen(backlog, now),
        };
        // A program may say again that it listens, with room for more. One that has yet to get sockets
        // for who comes listens already.
        if place.listens() {
            let opened = self.open();
            if opened || !listened {
                self.say();
            }
        }
        done
    }

    /// Whether whoever comes gets a socket that a guest process made before ([`Self::provide`]).
    /// A host that makes the socket of who came itself takes none.
    pub(crate) fn given() -> bool {
        host::GIVEN
    }

    /// Whoever comes next gets `socket`, which is this function's to close, or one the host makes
    /// then when it takes none ([`Self::given`]). What is wrong is told when the guest asks who
    /// came, too.
    pub(crate) fn provide(&self, number: u64, socket: Option<usize>) -> Result<(), i32> {
        match self.place(number).ok_or(GONE)? {
            Held::One(place) => place.provide(socket),
            Held::Apart(_) => {
                drop(socket.map(Owned::of));
                Ok(())
            }
        }
    }

    /// The socket of who came, which is the caller's to close. What one with a socket for each address
    /// lacks is made by `now`.
    pub(crate) fn take(&self, number: u64, now: Option<&Now>) -> Result<usize, i32> {
        match self.place(number).ok_or(GONE)? {
            Held::One(place) => Place::taken(&mut place.state()),
            Held::Apart(apart) => apart.take(now),
        }
    }

    pub(crate) fn here(&self, number: u64) -> Option<SocketAddr> {
        Some(self.place(number)?.here())
    }

    pub(crate) fn state(&self, number: u64) -> u64 {
        let news = match self.place(number) {
            None => return ENDED | BROKEN,
            Some(Held::One(place)) => {
                let state = place.state();
                state.came || state.error != 0
            }
            Some(Held::Apart(apart)) => !locked(&apart.queue).came.is_empty(),
        };
        if news {
            BYTES
        } else {
            0
        }
    }

    pub(crate) fn close(&self, number: u64) {
        let place = self.places().remove(&number);
        if let Some(place) = place {
            let listened = place.listens();
            place.end();
            if listened {
                // Another may have waited for its port at localhost.
                self.open();
                self.say();
            }
        }
    }
}

impl Drop for Listens {
    fn drop(&mut self) {
        let places = std::mem::take(&mut *self.places());
        for place in places.into_values() {
            place.end();
        }
    }
}
