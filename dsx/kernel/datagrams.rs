//! The datagrams a guest exchanges with other computers.
//!
//! A socket of the guest's for datagrams has one of the host's beside it from when it takes an
//! address for others to send to, or from the first time it reaches out. The two have the same
//! port. What comes is taken
//! by the guest's kernel itself, straight from the host, when it has been told that there is
//! something: nothing is kept here.

use crate::apart::{
    self, locked, Asked, Asks, At, Follower, How, Later, Need, Now, Owned, Parts, Several, IN_USE,
    WANTED,
};
use crate::guard::{Guard, Peers};
use crate::links::{Setting, Shared, BROKEN, ENDED, MADE, SPACE};
use crate::listens::{Listening, Program};
use crate::localhost::{self, Applies, Localhost, Opens, Owner, Protocol, Way};
use crate::networks::Network;
use crate::ruled::{self, Part, Ruled, Ruler, Says, Serves};
use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

#[cfg(windows)]
#[path = "datagrams.mingw.rs"]
mod host;
#[cfg(unix)]
#[path = "datagrams.posix.rs"]
mod host;
#[cfg(not(any(windows, unix)))]
mod host {
    //! No guest process runs on these hosts yet, so there is no socket of one.
    use super::{IpAddr, Network, Place, Setting, SocketAddr, Way};
    use std::sync::Arc;

    pub(super) const GROUPS_APART: bool = false;

    pub(super) fn hears(_: &[Network], _: u16) -> Vec<SocketAddr> {
        Vec::new()
    }

    pub(super) enum Socket {}

    impl Socket {
        pub(super) fn new(
            _: usize,
            _: SocketAddr,
            _: super::Wanted,
        ) -> Result<(Self, SocketAddr, bool), i32> {
            Err(super::UNREACHABLE)
        }
        pub(super) fn at_localhost(_: Way, _: SocketAddr) -> Result<Self, i32> {
            Err(super::UNREACHABLE)
        }
        pub(super) fn hears_all(&self, _: bool) {
            match *self {}
        }
        pub(super) fn peer(&self, _: Option<SocketAddr>) -> Result<SocketAddr, i32> {
            match *self {}
        }
        pub(super) fn send(
            &self,
            _: &Arc<Place>,
            _: Option<SocketAddr>,
            _: &[u8],
        ) -> Result<bool, i32> {
            match *self {}
        }
        pub(super) fn receive(&self, _: &mut [u8]) -> Result<Option<(usize, SocketAddr)>, i32> {
            match *self {}
        }
        pub(super) fn watch(&self, _: &Arc<Place>) -> Result<bool, i32> {
            match *self {}
        }
        pub(super) fn set(&self, _: Setting) {
            match *self {}
        }
        pub(super) fn group(&self, _: IpAddr, _: u32, _: bool) -> Result<(), i32> {
            match *self {}
        }
        pub(super) fn abandon(&self) {
            match *self {}
        }
        pub(super) fn close(&self) {
            match *self {}
        }
    }
}

/// How a socket for datagrams is to have its address.
#[derive(Clone, Copy, Default)]
pub struct Wanted {
    /// With that port, and no other when the host has given it away.
    pub exact: bool,
    /// Others may have the same one when they want it so too, as a program says of a port at
    /// which many listen.
    pub shared: bool,
    /// One for IPv6 is not for IPv4 as well.
    pub ipv6_alone: bool,
    /// The program chose the port, so others may know it: a rule may say who reaches it at localhost
    /// ([`crate::localhost`]).
    pub serves: bool,
}

impl Wanted {
    pub(crate) fn how(self) -> How {
        How {
            datagrams: true,
            shared: self.shared,
            one_of_all: false,
        }
    }
}

/// How many bytes the host keeps for a socket until the guest's kernel takes them. The kernel
/// counts what it keeps for the program by itself.
#[cfg_attr(
    not(any(windows, unix)),
    expect(dead_code, reason = "only a host with sockets keeps bytes")
)]
const ROOM: u32 = 1 << 20;

/// The address of anyone, of IPv6 or of IPv4, at `port`.
#[cfg_attr(
    not(any(windows, unix, test)),
    expect(dead_code, reason = "only a host with sockets has addresses")
)]
fn anyone(ipv6: bool, port: u16) -> SocketAddr {
    match ipv6 {
        true => (std::net::Ipv6Addr::UNSPECIFIED, port).into(),
        false => (std::net::Ipv4Addr::UNSPECIFIED, port).into(),
    }
}

/// Where a datagram for `to` goes from a socket for IPv6 (`ipv6`) or for IPv4: a socket for
/// IPv6 reaches IPv4 too, by addresses that say so.
#[cfg_attr(
    not(any(windows, unix, test)),
    expect(dead_code, reason = "only a host with sockets sends")
)]
fn reaching(ipv6: bool, to: SocketAddr) -> SocketAddr {
    match to {
        SocketAddr::V4(to) if ipv6 => (to.ip().to_ipv6_mapped(), to.port()).into(),
        to => to,
    }
}

/// Has a socket take the address `at` with `have`, or, when the host has given that port away
/// and the socket is not `wanted` with that one alone, one whose port the host chooses.
#[cfg_attr(
    not(any(windows, unix, test)),
    expect(dead_code, reason = "only a host with sockets has addresses")
)]
fn take_address<T>(
    at: SocketAddr,
    wanted: Wanted,
    have: impl Fn(SocketAddr) -> Result<T, i32>,
) -> Result<T, i32> {
    match have(at) {
        Err(_) if !wanted.exact && at.port() != 0 => have(anyone(at.is_ipv6(), 0)),
        had => had,
    }
}

/// The kernel's error number for a network that cannot be reached (`ENETUNREACH`).
const UNREACHABLE: i32 = 101;
/// The kernel's error number for what cannot be done without waiting (`EAGAIN`).
pub const AGAIN: i32 = 11;
/// The kernel's error number for a socket that is not there (`EBADF`).
const GONE: i32 = 9;
/// The kernel's error number for a network that is not there (`ENODEV`).
const NO_NETWORK: i32 = 19;
/// The kernel's error number for a datagram longer than what it is to go to (`EMSGSIZE`).
const TOO_LONG: i32 = 90;
/// The kernel's error number for what nobody was there to take (`ECONNREFUSED`).
const REFUSED: i32 = 111;

struct State {
    /// The host tells of the next datagram that comes.
    watching: bool,
    /// The host has yet to take the last datagram.
    sending: bool,
    /// What the host said while it sent for the guest: the last of it, until the kernel takes it.
    said: Option<i32>,
    here: SocketAddr,
    /// The host's programs it heard from, which it may answer.
    heard: Peers,
    over: bool,
    closed: bool,
}

/// One socket.
struct Place {
    number: u64,
    links: Weak<Shared>,
    socket: host::Socket,
    state: Mutex<State>,
    /// The guest's socket that this is one of several for.
    whose: Option<Weak<Apart>>,
}

#[cfg_attr(
    not(any(windows, unix)),
    expect(dead_code, reason = "only a host with sockets says how it went")
)]
impl Place {
    /// A place whose socket is `socket`, and whether that shows that no other program has the port at
    /// every address.
    fn new(
        number: u64,
        links: &Weak<Shared>,
        socket: usize,
        at: SocketAddr,
        wanted: Wanted,
        whose: Option<Weak<Apart>>,
    ) -> Result<(Arc<Self>, bool), i32> {
        let (socket, here, nobody_has_all) = host::Socket::new(socket, at, wanted)?;
        Ok((
            Self::of(number, links, (socket, here), whose),
            nobody_has_all,
        ))
    }

    fn of(
        number: u64,
        links: &Weak<Shared>,
        (socket, here): (host::Socket, SocketAddr),
        whose: Option<Weak<Apart>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            number,
            links: links.clone(),
            socket,
            state: Mutex::new(State {
                watching: false,
                sending: false,
                said: None,
                here,
                heard: Peers::default(),
                over: false,
                closed: false,
            }),
            whose,
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Something came, or the host watches no more.
    fn stirred(self: &Arc<Self>) {
        let mut state = self.state();
        state.watching = false;
        self.settle(state);
    }

    /// The host took the datagram that it had no room for at first.
    fn went(self: &Arc<Self>) {
        let mut state = self.state();
        state.sending = false;
        self.settle(state);
    }

    /// The host said `error` of the socket to a call the guest's program does not wait for. It hears
    /// it once, from the next that looks, as of any error of a socket.
    #[cfg(unix)]
    fn said(self: &Arc<Self>, error: i32) {
        let mut state = self.state();
        state.said = Some(error);
        self.settle(state);
    }

    fn settle(self: &Arc<Self>, mut state: MutexGuard<'_, State>) {
        if !state.over {
            drop(state);
            if let Some(apart) = self.whose.as_ref().and_then(Weak::upgrade) {
                apart.ready(self);
            }
            if let Some(links) = self.links.upgrade() {
                links.tell(self.number);
            }
        } else if !state.watching && !state.sending && !state.closed {
            state.closed = true;
            self.socket.close();
        }
    }

    /// Sends one datagram, or says [`AGAIN`] while the host has yet to take the last one.
    fn send(self: &Arc<Self>, to: Option<SocketAddr>, bytes: &[u8]) -> Result<(), i32> {
        let mut state = self.state();
        if state.sending {
            return Err(AGAIN);
        }
        state.sending = !self.socket.send(self, to, bytes)?;
        Ok(())
    }

    /// Takes the next datagram ([`Datagrams::receive`]).
    fn receive(self: &Arc<Self>, to: &mut [u8]) -> Result<(usize, SocketAddr), i32> {
        let mut state = self.state();
        if let Some(error) = state.said.take() {
            return Err(error);
        }
        loop {
            if let Some(came) = self.socket.receive(to)? {
                return Ok(came);
            }
            if state.watching || state.over {
                return Err(AGAIN);
            }
            #[cfg(test)]
            tests::nothing_was_there();
            state.watching = self.socket.watch(self)?;
            if state.watching {
                return Err(AGAIN);
            }
            // Something came since, which the host tells only who takes it: once.
        }
    }

    fn end(self: &Arc<Self>) {
        let mut state = self.state();
        state.over = true;
        self.socket.abandon();
        self.settle(state);
    }
}

impl Part for Place {
    fn is_over(&self) -> bool {
        self.state().over
    }

    fn end(self: &Arc<Self>) {
        Place::end(self);
    }
}

/// A group that the guest's socket hears.
struct Joined {
    group: IpAddr,
    network: u32,
    /// The socket that is a member for it. Another is made one when this is gone.
    on: Weak<Place>,
}

/// What the guest's one socket is, whichever of the host's stand for it.
#[derive(Default)]
struct About {
    /// The host's programs it heard from, which it may answer.
    heard: Peers,
    asked: Asked,
    /// What was set of it, the last of each kind, for the sockets that are made later.
    settings: Vec<Setting>,
    groups: Vec<Joined>,
    /// This side's address, while it is for one other side.
    connected: Option<SocketAddr>,
    /// A socket is missing that may be had now.
    missing: bool,
    over: bool,
    /// The kernel said that it is there for others, and whose it is.
    serves: bool,
    user: Option<u32>,
    program: Program,
}

/// One socket of the guest's for every address, with one of the host's for each ([`crate::apart`]).
struct Apart {
    this: Weak<Self>,
    asks: Asks,
    wanted: Wanted,
    guard: Option<Guard>,
    /// Nobody waits for a process with that held, and neither `about` nor `order` is held when
    /// somebody waits for it.
    parts: Mutex<Parts<Arc<Place>>>,
    about: Mutex<About>,
    /// The sockets at which something may have come, in the order in which the host said so.
    order: Mutex<VecDeque<Arc<Place>>>,
    /// What became of it at localhost, where a rule says which of its parts are there.
    ruled: Option<Mutex<Ruled>>,
}

impl Serves for Apart {
    type Part = Place;

    const PROTOCOL: Protocol = Protocol::Udp;

    fn parts(&self) -> &Mutex<Parts<Arc<Place>>> {
        &self.parts
    }

    fn ruled(&self) -> Option<&Mutex<Ruled>> {
        self.ruled.as_ref()
    }

    /// One that is for one other side serves nobody else.
    fn owner(&self) -> Option<Owner> {
        let about = locked(&self.about);
        let serves = about.serves && !about.over && about.connected.is_none();
        let user = about.user.filter(|_| serves)?;
        let group = about.program.group.clone();
        Some(Owner { user, group })
    }

    fn come(&self, at: At, alone: bool, opens: &dyn Opens) -> Result<(), i32> {
        let every = self.let_go_of_every();
        let came = (opens.open_datagrams(at.at, alone, self.wanted.shared))
            .and_then(|way| self.has_at_localhost(at, way));
        if every {
            apart::follow(self, true);
        }
        came
    }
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
        if self.is_not_for_all() {
            return Vec::new();
        }
        parts.keep(|_, place| !place.state().over, |_| {});
        let mut wanted = self.addresses(networks);
        ruled::leave_to_the_rule(self, &parts, &mut wanted);
        let missing = parts.missing(wanted, |place| place.end());
        self.hear(&parts);
        missing
    }

    fn have(&self, at: &At, socket: Owned, again: &mut Vec<At>, tell: bool) -> Result<bool, i32> {
        let mut parts = locked(&self.parts);
        if self.is_not_for_all() || parts.has(at) {
            return Ok(false);
        }
        if at.need != Need::Hears {
            // A host may refuse an address while a socket has all of them, also one of the guest's
            // that only hears there. That one comes last again.
            again.extend(parts.iter().map(|it| it.0).filter(is_every));
            parts.keep(|at, _| !is_every(at), |it| it.end());
        }
        let (place, nobody_has_all) = self.place(at, socket)?;
        parts.push(*at, place.clone());
        self.hear(&parts);
        drop(parts);
        // The host tells of what comes to one once it was asked in vain.
        self.ready(&place);
        if let Some(links) = self.asks.links.upgrade().filter(|_| tell) {
            links.tell(self.asks.number);
        }
        Ok(nobody_has_all)
    }

    fn lacks(&self) {
        locked(&self.about).missing = true;
    }
}

impl Apart {
    fn new(
        links: &Arc<Shared>,
        at: SocketAddr,
        wanted: Wanted,
        guard: Option<Guard>,
        later: Later,
        ruled: bool,
    ) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            this: this.clone(),
            asks: Asks::new(links, at, wanted.ipv6_alone, wanted.how(), later),
            wanted,
            guard,
            parts: Mutex::default(),
            about: Mutex::default(),
            order: Mutex::default(),
            ruled: ruled.then(Mutex::default),
        })
    }

    /// Lets go of the sockets that have every address, beside which a host may refuse another. Whether
    /// there was one.
    fn let_go_of_every(&self) -> bool {
        let mut parts = locked(&self.parts);
        let there = parts.iter().any(|it| is_every(&it.0));
        parts.keep(|at, _| !is_every(at), |it| it.end());
        there
    }

    /// Has the socket that `way` leads to be at `at`, an address of localhost.
    fn has_at_localhost(&self, at: At, way: Way) -> Result<(), i32> {
        let socket = host::Socket::at_localhost(way, at.at)?;
        let whose = Some(self.this.clone());
        let place = Place::of(self.asks.number, &self.asks.links, (socket, at.at), whose);
        self.dress(&place, at.at.is_ipv6());
        let mut parts = locked(&self.parts);
        if self.is_not_for_all() {
            // The guest gave it up meanwhile.
            place.end();
            return Ok(());
        }
        parts.push(at, place.clone());
        drop(parts);
        // The host tells of what comes to it once it was asked in vain.
        self.ready(&place);
        if let Some(links) = self.asks.links.upgrade() {
            links.tell(self.asks.number);
        }
        Ok(())
    }

    /// One that is for one other side has the one address it reaches that from.
    fn is_not_for_all(&self) -> bool {
        let about = locked(&self.about);
        about.over || about.connected.is_some()
    }

    /// `socket` at `at`, with all that was set of the guest's.
    fn place(&self, at: &At, socket: Owned) -> Result<(Arc<Place>, bool), i32> {
        let wanted = Wanted {
            exact: true,
            // What is sent to many is heard by each of them.
            shared: self.wanted.shared || at.need == Need::Hears,
            ipv6_alone: true,
            serves: self.wanted.serves,
        };
        let made = Place::new(
            self.asks.number,
            &self.asks.links,
            socket.give(),
            at.at,
            wanted,
            Some(self.this.clone()),
        )
        .map_err(apart::refusal)?;
        self.dress(&made.0, at.at.is_ipv6());
        Ok(made)
    }

    /// Has `place` have all that was set of the guest's.
    fn dress(&self, place: &Place, ipv6: bool) {
        if let Some(guard) = &self.guard {
            place.socket.set(Setting::Group(guard.first_group(ipv6)));
        }
        for setting in &locked(&self.about).settings {
            place.socket.set(*setting);
        }
    }

    /// The addresses there are to be sockets at, on `networks`.
    fn addresses(&self, networks: &[Network]) -> Vec<At> {
        let port = self.asks.at.port();
        let mut found = self.asks.addresses(networks);
        // What is sent to many comes to none that has an address of localhost alone.
        if !self.asks.at.ip().is_unspecified() {
            return found;
        }
        let mut hears = Vec::new();
        if self.asks.kinds().any(|ipv6| !ipv6) {
            hears = host::hears(networks, port);
        }
        if host::GROUPS_APART {
            let about = locked(&self.about);
            hears.extend((about.groups.iter()).map(|it| group_at(it.group, it.network, port)));
        }
        for at in hears.into_iter().map(At::hears) {
            if !found.contains(&at) {
                found.push(at);
            }
        }
        found
    }

    /// Has a socket at each address again: at once in a call of a program, whose process makes them
    /// `now`.
    fn fill(&self, now: Option<&Now>) -> Result<(), i32> {
        match now {
            Some(now) => apart::fill(self, now, false),
            None => {
                apart::follow(self, true);
                Ok(())
            }
        }
    }

    /// Has the sockets there are hear what is sent to many: each network's by one, and each group by
    /// another when the one that did is gone.
    fn hear(&self, parts: &Parts<Arc<Place>>) {
        if !self.asks.at.ip().is_unspecified() {
            return;
        }
        self.hear_once(parts);
        for it in &mut locked(&self.about).groups {
            if it.on.upgrade().is_none_or(|on| on.state().over) {
                if let Ok(on) = self.join(parts, it.group, it.network) {
                    it.on = on;
                }
            }
        }
    }

    /// Where every socket on a network hears what is sent to all of it, one of them does.
    fn hear_once(&self, parts: &Parts<Arc<Place>>) {
        let mut networks = Vec::new();
        for (at, place) in parts.iter() {
            if at.need == Need::Network && at.at.is_ipv4() {
                let first = !networks.contains(&at.network);
                networks.push(at.network);
                place.socket.hears_all(first);
            }
        }
    }

    /// Makes a socket a member of the group, and returns which.
    fn join(
        &self,
        parts: &Parts<Arc<Place>>,
        group: IpAddr,
        network: u32,
    ) -> Result<Weak<Place>, i32> {
        let at = group_at(group, network, self.asks.at.port());
        let found = match host::GROUPS_APART {
            true => (parts.iter().find(|it| it.0.at == at)).ok_or(IN_USE)?,
            false => (parts.sender(SocketAddr::new(group, at.port()), network, apart::route))
                .filter(|it| network == 0 || it.0.network == network)
                .ok_or(NO_NETWORK)?,
        };
        found.1.socket.group(group, network, true)?;
        Ok(Arc::downgrade(&found.1))
    }

    fn group(&self, group: IpAddr, network: u32, join: bool, now: Option<&Now>) -> Result<(), i32> {
        let place = {
            let about = locked(&self.about);
            let known = (about.groups.iter()).find(|it| (it.group, it.network) == (group, network));
            known.map(|it| it.on.clone())
        };
        if join == place.is_some() {
            // The host's words for a member twice and for one that is none.
            return Err(if join { IN_USE } else { apart::NO_ADDRESS });
        }
        if let Some(place) = place {
            if let Some(place) = place.upgrade().filter(|it| !it.state().over) {
                place.socket.group(group, network, false)?;
            }
            (locked(&self.about).groups).retain(|it| (it.group, it.network) != (group, network));
            // A socket that was there for the group alone goes.
            apart::follow(self, true);
            return Ok(());
        }
        locked(&self.about).groups.push(Joined {
            group,
            network,
            on: Weak::new(),
        });
        if !self.asks.at.ip().is_unspecified() {
            // It is a member, as on Linux, and nothing comes of it.
            return Ok(());
        }
        let filled = match host::GROUPS_APART {
            true => self.fill(now),
            false => Ok(()),
        };
        if filled == Err(WANTED) {
            // This is asked again, as by one that is no member yet.
            (locked(&self.about).groups).retain(|it| (it.group, it.network) != (group, network));
            return filled;
        }
        let mut parts = locked(&self.parts);
        let mut about = locked(&self.about);
        // One that is for one other side hears no group, as on Linux. It does once it is not.
        if about.connected.is_some() {
            return Ok(());
        }
        let last = about.groups.last().map(|it| it.on.clone());
        let joined = match last.filter(|on| on.strong_count() > 0) {
            Some(on) => Ok(on),
            // It is a member once its process made the socket.
            None if host::GROUPS_APART && now.is_none() => return Ok(()),
            None => filled.and_then(|()| self.join(&parts, group, network)),
        };
        match joined {
            Ok(on) => {
                if let Some(it) = about.groups.last_mut() {
                    it.on = on;
                }
                Ok(())
            }
            Err(error) => {
                about.groups.pop();
                let port = self.asks.at.port();
                let at = group_at(group, network, port);
                let used =
                    (about.groups.iter()).any(|it| group_at(it.group, it.network, port) == at);
                if host::GROUPS_APART && !used {
                    parts.keep(|it, _| it.at != at, |place| place.end());
                }
                Err(error)
            }
        }
    }

    /// Something may have come to `place`.
    fn ready(&self, place: &Arc<Place>) {
        let mut order = locked(&self.order);
        if !order.iter().any(|it| Arc::ptr_eq(it, place)) {
            order.push_back(place.clone());
        }
    }

    fn receive(&self, to: &mut [u8]) -> Result<(usize, SocketAddr), i32> {
        let mut before: Option<(Arc<Place>, i32)> = None;
        let mut again = false;
        if std::mem::take(&mut locked(&self.about).missing) {
            apart::follow(self, true);
        } else if self.asks.is_wanting() {
            // The kernel found no program that has it open, or did not know a new socket yet. There
            // is one now.
            self.asks.want(true);
        }
        loop {
            let next = locked(&self.order).pop_front();
            let place = next.ok_or(AGAIN)?;
            let came = place.receive(to);
            let connected = locked(&self.about).connected.is_some();
            match came {
                // The host tells of the next one there.
                Err(AGAIN) => {}
                Ok((count, from)) => {
                    // It is behind the others that something came to, if there is more.
                    self.ready(&place);
                    if self.is_unruled(from, &place) {
                        continue;
                    }
                    self.heard(from, &place);
                    return Ok((count, from));
                }
                // It is for the guest to know what became of what it sent. Without one other side
                // it is not told, as it cannot say of what.
                Err(error) if connected => {
                    self.ready(&place);
                    return Err(error);
                }
                // Each is about one datagram, and there may be as many.
                Err(REFUSED | TOO_LONG) => self.ready(&place),
                // What says the same again without a datagram between is broken. There is another
                // for it, if the host still has the address.
                Err(error) => {
                    let is = |it: &(Arc<Place>, i32)| Arc::ptr_eq(&it.0, &place) && it.1 == error;
                    if before.as_ref().is_some_and(is) || error == GONE {
                        place.end();
                        if !std::mem::replace(&mut again, true) {
                            apart::follow(self, true);
                        }
                    } else {
                        self.ready(&place);
                        before = Some((place, error));
                    }
                }
            }
        }
    }

    /// Whether a program of the host's at `from` came to localhost by a socket for every address, which
    /// no rule says of.
    fn is_unruled(&self, from: SocketAddr, place: &Arc<Place>) -> bool {
        let of_host = self.ruled.is_some() && from.ip().to_canonical().is_loopback();
        of_host && {
            let parts = locked(&self.parts);
            let mut every = parts.iter().filter(|it| is_every(&it.0));
            every.any(|it| Arc::ptr_eq(&it.1, place))
        }
    }

    /// `place` heard from `from`.
    fn heard(&self, from: SocketAddr, place: &Arc<Place>) {
        let parts = locked(&self.parts);
        let mut about = locked(&self.about);
        if let Some(guard) = &self.guard {
            guard.heard(from, &mut about.heard);
        }
        let found = parts.iter().find(|it| Arc::ptr_eq(&it.1, place));
        if let Some((at, _)) = found.filter(|it| it.0.need != Need::Hears) {
            about.asked.keep(from, at.at, parts.answers(from, at));
        }
    }

    /// The socket that a datagram to `to` goes out from: the one at which that one asked, or else the
    /// one that the host would choose.
    fn towards(&self, to: SocketAddr) -> Result<Arc<Place>, i32> {
        let parts = locked(&self.parts);
        let (asked, network) = {
            let about = locked(&self.about);
            if let Some(guard) = &self.guard {
                guard.check(to, &about.heard)?;
            }
            let ipv6 = to.ip().to_canonical().is_ipv6();
            let network = about.settings.iter().find_map(|it| match it {
                Setting::Group(group) if group.ipv6 == ipv6 => Some(group.network),
                _ => None,
            });
            let network = network.filter(|_| to.ip().to_canonical().is_multicast());
            (about.asked.get(to), network.unwrap_or(0))
        };
        let asked = asked.and_then(|at| parts.iter().find(|it| it.0.at == at));
        (asked.or_else(|| parts.sender(to, network, apart::route)))
            .map(|it| it.1.clone())
            .ok_or(UNREACHABLE)
    }

    fn send(&self, to: Option<SocketAddr>, bytes: &[u8], now: Option<&Now>) -> Result<(), i32> {
        // The program may have heard of an address that its process has not made a socket for.
        let missing = std::mem::take(&mut locked(&self.about).missing);
        if missing || self.asks.is_behind() {
            self.fill(now).inspect_err(|_| self.lacks())?;
        }
        let connected = locked(&self.about).connected.is_some();
        let place = match to.map(canonical) {
            Some(to) if !connected => self.towards(to)?,
            to => {
                if let (Some(guard), Some(to)) = (&self.guard, to) {
                    guard.check(to, &locked(&self.about).heard)?;
                }
                let parts = locked(&self.parts);
                let one = parts.iter().next().map(|it| it.1.clone());
                one.ok_or(UNREACHABLE)?
            }
        };
        place.send(to.map(canonical), bytes)
    }

    /// The one other side the socket is for, or none again. One socket is enough for that one, and
    /// the others go: nothing that comes to them is the guest's then.
    fn peer(&self, to: Option<SocketAddr>, now: Option<&Now>) -> Result<(), i32> {
        let to = to.map(canonical);
        let (was, missing) = {
            let mut about = locked(&self.about);
            let missing = std::mem::take(&mut about.missing);
            (about.connected.take().is_some(), missing)
        };
        if was {
            let one = locked(&self.parts).iter().next().map(|it| it.1.clone());
            if let Some(one) = one {
                let _ = one.socket.peer(None);
            }
        }
        // It lacks the others also when this was asked before and its process had yet to make them.
        if was || missing {
            self.fill(now).inspect_err(|_| self.lacks())?;
        }
        let Some(to) = to else {
            return Ok(());
        };
        let place = self.towards(to)?;
        let here = place.socket.peer(Some(to))?;
        place.state().here = here;
        let mut parts = locked(&self.parts);
        locked(&self.about).connected = Some(here);
        parts.keep(|_, it| Arc::ptr_eq(it, &place), |it| it.end());
        locked(&self.order).retain(|it| Arc::ptr_eq(it, &place));
        Ok(())
    }

    fn set(&self, setting: Setting) {
        let parts = locked(&self.parts);
        {
            let mut about = locked(&self.about);
            about.settings.retain(|it| match (it, &setting) {
                (Setting::Group(it), Setting::Group(now)) => it.ipv6 != now.ipv6,
                (it, now) => std::mem::discriminant(it) != std::mem::discriminant(now),
            });
            about.settings.push(setting);
        }
        for (_, place) in parts.iter() {
            place.socket.set(setting);
        }
    }

    fn sending(&self) -> bool {
        locked(&self.parts).iter().any(|it| it.1.state().sending)
    }

    fn end(&self) {
        locked(&self.about).over = true;
        for place in locked(&self.parts).drain() {
            place.end();
        }
        locked(&self.order).clear();
    }
}

/// Whether it stands for every address of the computer's.
fn is_every(at: &At) -> bool {
    at.at.ip().is_unspecified()
}

/// The address by its own kind: an IPv4 one within IPv6 is an IPv4 one.
fn canonical(at: SocketAddr) -> SocketAddr {
    match at.ip().to_canonical() {
        ip @ IpAddr::V4(_) => SocketAddr::new(ip, at.port()),
        IpAddr::V6(_) => at,
    }
}

/// Where a socket that hears `group` on `network` is. One that means something on a network alone
/// says which.
fn group_at(group: IpAddr, network: u32, port: u16) -> SocketAddr {
    match group {
        IpAddr::V6(ip) if ip.octets()[1] & 0xf <= 2 => {
            std::net::SocketAddrV6::new(ip, port, 0, network).into()
        }
        ip => SocketAddr::new(ip, port),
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

    /// Where a program serves, once the kernel said so and whose it is.
    fn listening(&self) -> Option<Listening> {
        let Self::Apart(apart) = self else {
            return None;
        };
        let user = apart.ruled.as_ref().and(apart.owner())?.user;
        let at = apart.asks.at;
        Some(Listening {
            port: at.port(),
            protocol: Protocol::Udp,
            user,
            for_localhost: !localhost::addresses(at.ip(), false).is_empty(),
            localhost: ruled::at_localhost(&**apart),
            program: locked(&apart.about).program.clone(),
        })
    }
}

/// The sockets of one kernel.
#[derive(Default)]
pub(crate) struct Datagrams {
    places: Mutex<BTreeMap<u64, Held>>,
    /// Keeps the guest from the host's own services, where this process does.
    pub(crate) guard: OnceLock<Guard>,
    says: OnceLock<Arc<Says>>,
    ruler: Ruler,
}

impl Applies for Datagrams {
    fn apply(&self) {
        if self.open_at_localhost() {
            self.say();
        }
    }
}

impl Datagrams {
    fn places(&self) -> MutexGuard<'_, BTreeMap<u64, Held>> {
        locked(&self.places)
    }

    fn place(&self, number: u64) -> Option<Held> {
        self.places().get(&number).cloned()
    }

    pub(crate) fn tell(&self, says: Arc<Says>) {
        let _ = self.says.set(says);
    }

    /// Has the host's programs reach those that serve at localhost as `localhost` says.
    pub(crate) fn at_localhost(self: &Arc<Self>, localhost: Localhost) {
        let who: Weak<Self> = Arc::downgrade(self);
        self.ruler.begin(localhost, who);
    }

    /// Whether a rule says who reaches a socket at `at` at localhost.
    pub(crate) fn is_ruled(&self, at: SocketAddr, wanted: Wanted) -> bool {
        wanted.serves && self.ruler.is_ruled(at, wanted.ipv6_alone)
    }

    /// Has each that serves be at localhost where the rule says now. Whether that changed anything.
    fn open_at_localhost(&self) -> bool {
        self.ruler.open(|| {
            (self.places().values())
                .filter_map(|it| match it {
                    Held::Apart(apart) => Some(apart.clone()),
                    Held::One(_) => None,
                })
                .collect()
        })
    }

    /// Says where programs serve now.
    fn say(&self) {
        if let Some(says) = self.says.get() {
            says.say(Protocol::Udp, || {
                (self.places().values().filter_map(Held::listening)).collect()
            });
        }
    }

    pub(crate) fn of_user(&self, number: u64, user: u32) {
        if let Some(Held::Apart(apart)) = self.place(number) {
            locked(&apart.about).user = Some(user);
        }
    }

    pub(crate) fn of_program(&self, number: u64, group: &str, name: &str) {
        if let Some(Held::Apart(apart)) = self.place(number) {
            locked(&apart.about).program = Program {
                group: group.to_owned(),
                name: name.to_owned(),
            };
        }
    }

    /// Others may reach the socket from now on. False when there is none of that number.
    pub(crate) fn serve(&self, number: u64) -> bool {
        match self.place(number) {
            None => false,
            Some(Held::One(_)) => true,
            Some(Held::Apart(apart)) => {
                if !std::mem::replace(&mut locked(&apart.about).serves, true) {
                    self.changed(&apart);
                }
                true
            }
        }
    }

    /// `apart` began to serve or does no more, for which another may have waited for its port at
    /// localhost.
    fn changed(&self, apart: &Apart) {
        if apart.ruled.is_some() {
            self.open_at_localhost();
            self.say();
        }
    }

    pub(crate) fn open(
        &self,
        links: &Arc<Shared>,
        socket: usize,
        at: SocketAddr,
        wanted: Wanted,
    ) -> Result<u64, i32> {
        let number = links.number();
        self.open_as(number, links, socket, at, wanted)?;
        Ok(number)
    }

    /// As [`Self::open`], for a number that the kernel has already.
    pub(crate) fn open_as(
        &self,
        number: u64,
        links: &Arc<Shared>,
        socket: usize,
        at: SocketAddr,
        wanted: Wanted,
    ) -> Result<(), i32> {
        let weak = Arc::downgrade(links);
        let (place, _) = Place::new(number, &weak, socket, at, wanted, None)?;
        if let Some(guard) = self.guard.get() {
            let first = guard.first_group(at.is_ipv6());
            place.socket.set(Setting::Group(first));
        }
        self.places().insert(number, Held::One(place));
        Ok(())
    }

    /// As [`Self::open`], with a socket that `now` makes at each address for `at`, which stands for
    /// all ([`crate::apart`]), and `later` for those that come.
    pub(crate) fn open_apart(
        &self,
        links: &Arc<Shared>,
        at: SocketAddr,
        wanted: Wanted,
        now: &Now,
        later: Later,
    ) -> Result<u64, i32> {
        let ruled = self.is_ruled(at, wanted);
        let guard = self.guard.get().cloned();
        let apart = Apart::new(links, at, wanted, guard, later, ruled);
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

    /// The socket as one with another for each address, if it is.
    pub(crate) fn apart(&self, number: u64) -> Option<Arc<dyn Follower>> {
        match self.place(number)? {
            Held::Apart(apart) => Some(apart),
            Held::One(_) => None,
        }
    }

    /// Whether a socket in `state` may send to `to`.
    fn check(&self, to: Option<SocketAddr>, state: &State) -> Result<(), i32> {
        match (self.guard.get(), to) {
            (Some(guard), Some(to)) => guard.check(to, &state.heard),
            _ => Ok(()),
        }
    }

    /// What that needs of one with a socket for each address, `now` makes.
    pub(crate) fn peer(
        &self,
        number: u64,
        to: Option<SocketAddr>,
        now: Option<&Now>,
    ) -> Result<(), i32> {
        match self.place(number).ok_or(GONE)? {
            Held::One(place) => {
                let mut state = place.state();
                self.check(to, &state)?;
                state.here = place.socket.peer(to)?;
                Ok(())
            }
            Held::Apart(apart) => {
                let connected = || locked(&apart.about).connected.is_some();
                let before = connected();
                let done = apart.peer(to, now);
                if before || connected() {
                    self.changed(&apart);
                }
                done
            }
        }
    }

    pub(crate) fn send(
        &self,
        number: u64,
        to: Option<SocketAddr>,
        bytes: &[u8],
        now: Option<&Now>,
    ) -> Result<(), i32> {
        match self.place(number).ok_or(GONE)? {
            Held::One(place) => {
                self.check(to, &place.state())?;
                place.send(to, bytes)
            }
            Held::Apart(apart) => apart.send(to, bytes, now),
        }
    }

    /// Takes the next datagram, and whose it is. [`AGAIN`] when none is there: the kernel is
    /// told of the next one then.
    pub(crate) fn receive(&self, number: u64, to: &mut [u8]) -> Result<(usize, SocketAddr), i32> {
        match self.place(number).ok_or(GONE)? {
            Held::One(place) => {
                let came = place.receive(to)?;
                if let Some(guard) = self.guard.get() {
                    guard.heard(came.1, &mut place.state().heard);
                }
                Ok(came)
            }
            Held::Apart(apart) => apart.receive(to),
        }
    }

    pub(crate) fn here(&self, number: u64) -> Option<SocketAddr> {
        Some(match self.place(number)? {
            Held::One(place) => place.state().here,
            Held::Apart(apart) => locked(&apart.about).connected.unwrap_or(apart.asks.at),
        })
    }

    pub(crate) fn state(&self, number: u64) -> u64 {
        let sending = match self.place(number) {
            None => return ENDED | BROKEN,
            Some(Held::One(place)) => place.state().sending,
            Some(Held::Apart(apart)) => apart.sending(),
        };
        if sending {
            MADE
        } else {
            MADE | SPACE
        }
    }

    pub(crate) fn set(&self, number: u64, setting: Setting) {
        let setting = match (self.guard.get(), setting) {
            (Some(guard), Setting::Group(to)) => Setting::Group(guard.group(to)),
            (_, setting) => setting,
        };
        match self.place(number) {
            Some(Held::One(place)) => place.socket.set(setting),
            Some(Held::Apart(apart)) => apart.set(setting),
            None => {}
        }
    }

    pub(crate) fn group(
        &self,
        number: u64,
        group: IpAddr,
        network: u32,
        join: bool,
        now: Option<&Now>,
    ) -> Result<(), i32> {
        match self.place(number).ok_or(GONE)? {
            Held::One(place) => place.socket.group(group, network, join),
            Held::Apart(apart) => apart.group(group, network, join, now),
        }
    }

    pub(crate) fn close(&self, number: u64) {
        let place = self.places().remove(&number);
        if let Some(place) = place {
            place.end();
            if let Held::Apart(apart) = place {
                self.changed(&apart);
            }
        }
    }
}

impl Drop for Datagrams {
    fn drop(&mut self) {
        let places = std::mem::take(&mut *self.places());
        for place in places.into_values() {
            place.end();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::links::Links;
    use std::cell::RefCell;
    use std::mem::ManuallyDrop;
    use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    const SOON: Duration = Duration::from_secs(10);
    const ECONNREFUSED: i32 = 111;

    thread_local! {
        /// What a test does on this thread once, after a socket was found empty and before the host
        /// is asked to tell of the next datagram.
        static THEN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        /// What a test does on this thread once as the guest sends, for which the host has no room
        /// then.
        #[cfg(unix)]
        static FULL: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    /// Only a build of these tests has the call of this, too.
    #[cfg(unix)]
    pub(super) fn no_room() -> bool {
        FULL.take().map(|then| then()).is_some()
    }

    /// Only a build of these tests has the call of this.
    pub(super) fn nothing_was_there() {
        if let Some(then) = THEN.take() {
            then();
        }
    }

    #[cfg(windows)]
    thread_local! {
        /// How often the host reported on this thread that a datagram's time to live ended, for a
        /// test that has it say so.
        static EXPIRED: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }

    /// The host's report that nobody was there, as the one that a datagram's time to live ended
    /// when a test wants that: no router is near that says so. Only a build of these tests has the
    /// call of this.
    #[cfg(windows)]
    pub(super) fn reported(error: i32) -> i32 {
        use windows_sys::Win32::Networking::WinSock::{WSAECONNRESET, WSAENETRESET};
        match EXPIRED.get() {
            Some(count) if error == WSAECONNRESET => {
                EXPIRED.set(Some(count + 1));
                WSAENETRESET
            }
            _ => error,
        }
    }

    /// A socket as a guest process makes one, and until the test ends the same for the test.
    #[cfg(windows)]
    fn socket() -> (usize, ManuallyDrop<UdpSocket>) {
        use std::os::windows::io::FromRawSocket;
        use windows_sys::Win32::Networking::WinSock as winsock;
        crate::links::sockets::ready();
        // SAFETY: the call takes values only.
        let socket = unsafe {
            winsock::WSASocketW(
                winsock::AF_INET.into(),
                winsock::SOCK_DGRAM,
                winsock::IPPROTO_UDP,
                std::ptr::null(),
                0,
                winsock::WSA_FLAG_OVERLAPPED | winsock::WSA_FLAG_NO_HANDLE_INHERIT,
            )
        };
        assert_ne!(socket, winsock::INVALID_SOCKET);
        // SAFETY: made just now, and closed only by whom it is given to.
        let same = unsafe { UdpSocket::from_raw_socket(socket as _) };
        (socket, ManuallyDrop::new(same))
    }

    #[cfg(unix)]
    fn socket() -> (usize, ManuallyDrop<UdpSocket>) {
        use std::os::fd::FromRawFd;
        // SAFETY: the call takes values only.
        let socket = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
        assert_ne!(socket, -1);
        // SAFETY: made just now, and closed only by whom it is given to.
        let same = unsafe { UdpSocket::from_raw_fd(socket) };
        (socket as usize, ManuallyDrop::new(same))
    }

    /// Waits until the host has something to read from `socket`, and takes nothing.
    #[cfg(windows)]
    fn wait_for_news(socket: &UdpSocket) {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock as winsock;
        let mut one = winsock::WSAPOLLFD {
            fd: socket.as_raw_socket() as usize,
            events: winsock::POLLRDNORM,
            revents: 0,
        };
        // SAFETY: one entry of this function's.
        let ready = unsafe { winsock::WSAPoll(&mut one, 1, SOON.as_millis() as i32) };
        assert_eq!(ready, 1, "nothing came");
    }

    #[cfg(unix)]
    fn wait_for_news(socket: &UdpSocket) {
        use std::os::fd::AsRawFd;
        let mut one = libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one entry of this function's.
        let ready = unsafe { libc::poll(&mut one, 1, SOON.as_millis() as i32) };
        assert_eq!(ready, 1, "nothing came");
    }

    /// The guest's sockets, and one of them for one other side.
    struct Guest {
        links: Links,
        raised: Receiver<()>,
        link: u64,
        /// The host's socket beside the guest's.
        same: ManuallyDrop<UdpSocket>,
    }

    impl Guest {
        fn of(peer: &UdpSocket) -> Self {
            let (raise, raised) = channel();
            let raise = Mutex::new(raise);
            let links = Links::new(&[], move || {
                let _ = raise.lock().unwrap().send(());
            });
            let (socket, same) = socket();
            let link = links
                .datagrams(socket, anyone(false, 0), Wanted::default())
                .unwrap();
            links.peer(link, peer.local_addr().ok()).unwrap();
            Self {
                links,
                raised,
                link,
                same,
            }
        }

        fn take(&self) -> Result<Vec<u8>, i32> {
            let mut room = [0; 100];
            let (count, _) = self.links.receive(self.link, &mut room)?;
            Ok(room[..count].to_vec())
        }

        /// Waits until the kernel is told that something came.
        fn told(&self) {
            self.raised.recv_timeout(SOON).expect("nobody was told");
            let mut news = [0; 4];
            let count = self.links.news(&mut news);
            assert_eq!(news[..count], [self.link]);
        }

        /// The socket is for another side now, and what that sends is all there is.
        fn hears_nothing_but(&self, bytes: &[u8]) {
            let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            (self.links.peer(self.link, peer.local_addr().ok())).unwrap();
            peer.send_to(bytes, self.links.here(self.link).unwrap())
                .unwrap();
            self.told();
            assert_eq!(self.take().as_deref(), Ok(bytes));
            assert_eq!(self.take(), Err(AGAIN));
        }
    }

    #[test]
    fn fr28_a_refusal_that_comes_before_the_wait_for_it_is_told_once() {
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let guest = Guest::of(&peer);
        drop(peer);
        // The socket is found empty first, and the wait begins after this.
        // The guest's own way to send waits for the taking to be over, so the host's is used.
        let socket = guest.same.try_clone().unwrap();
        THEN.set(Some(Box::new(move || {
            socket.send(b"anybody?").unwrap();
            wait_for_news(&socket);
        })));
        let taken = guest.take();
        // Linux and macOS begin the wait all the same, which ends at once.
        if taken == Err(AGAIN) {
            guest.told();
            assert_eq!(guest.take(), Err(ECONNREFUSED));
        } else {
            assert_eq!(taken, Err(ECONNREFUSED));
        }
        assert!(THEN.take().is_none(), "the refusal came in no such moment");
        assert_eq!(guest.take(), Err(AGAIN));
        guest.hears_nothing_but(b"later");
    }

    #[test]
    fn fr28_a_refusal_that_ends_the_wait_for_it_is_told_once() {
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let guest = Guest::of(&peer);
        drop(peer);
        assert_eq!(guest.take(), Err(AGAIN));
        guest.links.send(guest.link, None, b"anybody?").unwrap();
        guest.told();
        assert_eq!(guest.take(), Err(ECONNREFUSED));
        assert_eq!(guest.take(), Err(AGAIN));
        guest.hears_nothing_but(b"later");
    }

    #[cfg(windows)]
    #[test]
    fn fr28_the_guest_hears_nothing_of_a_datagram_whose_time_to_live_ended() {
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let guest = Guest::of(&peer);
        drop(peer);
        EXPIRED.set(Some(0));
        // It comes before the wait for the next begins, which the host refuses then: told twice.
        let socket = guest.same.try_clone().unwrap();
        THEN.set(Some(Box::new(move || {
            socket.send(b"far away").unwrap();
            wait_for_news(&socket);
        })));
        assert_eq!(guest.take(), Err(AGAIN));
        assert_eq!(EXPIRED.get(), Some(2));
        // It ends the wait.
        guest.links.send(guest.link, None, b"far away").unwrap();
        guest.told();
        assert_eq!(guest.take(), Err(AGAIN));
        assert_eq!(EXPIRED.get(), Some(3));
        guest.hears_nothing_but(b"later");
    }

    #[cfg(unix)]
    #[test]
    fn fr28_a_refusal_told_to_a_datagram_that_waited_for_room_costs_neither() {
        // A port that the host gives to nobody who asks for any, so it is free again below. The tests of
        // `apart` look for theirs from 26000 on.
        let peer = (20_000..26_000)
            .find_map(|port| UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).ok())
            .unwrap();
        let at = peer.local_addr().unwrap();
        let guest = Guest::of(&peer);
        let socket = guest.same.try_clone().unwrap();
        let (back, there) = channel();
        FULL.set(Some(Box::new(move || {
            drop(peer);
            socket.send(b"anybody?").unwrap();
            wait_for_news(&socket);
            back.send(UdpSocket::bind(at).unwrap()).unwrap();
        })));
        guest.links.send(guest.link, None, b"late").unwrap();
        let peer = there.try_recv().expect("the datagram did not wait");
        peer.set_read_timeout(Some(SOON)).unwrap();
        let mut room = [0; 100];
        let count = peer.recv(&mut room).expect("the datagram was lost");
        assert_eq!(&room[..count], b"late");
        // The kernel is told of the refusal, and that the next datagram may be sent.
        guest.raised.recv_timeout(SOON).expect("nobody was told");
        guest.raised.recv_timeout(SOON).expect("nobody was told");
        assert_eq!(guest.take(), Err(ECONNREFUSED));
        assert_eq!(guest.take(), Err(AGAIN));
        guest.hears_nothing_but(b"later");
    }

    #[test]
    fn fr28_a_datagram_that_comes_before_the_wait_for_it_is_taken_once() {
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let guest = Guest::of(&peer);
        let here = guest.links.here(guest.link).unwrap();
        let socket = guest.same.try_clone().unwrap();
        THEN.set(Some(Box::new(move || {
            peer.send_to(b"now", here).unwrap();
            wait_for_news(&socket);
        })));
        assert_eq!(guest.take(), Err(AGAIN));
        guest.told();
        assert_eq!(guest.take().as_deref(), Ok(&b"now"[..]));
        assert_eq!(guest.take(), Err(AGAIN));
        guest.hears_nothing_but(b"later");
    }

    #[test]
    fn fr49_a_socket_for_ipv6_reaches_ipv4_by_a_mapped_address() {
        let to = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2), 53));
        let mapped = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2).to_ipv6_mapped(), 53));
        assert_eq!(reaching(true, to), mapped);
        assert_eq!(reaching(false, to), to);
        let six = SocketAddr::from((Ipv6Addr::LOCALHOST, 53));
        assert_eq!(reaching(true, six), six);
    }

    #[test]
    fn fr49_a_port_given_away_is_chosen_anew_unless_it_is_wanted_alone() {
        let at = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 5353));
        let tried = Mutex::new(Vec::new());
        let have = |at: SocketAddr| {
            tried.lock().unwrap().push(at);
            if at.port() == 0 {
                Ok(())
            } else {
                Err(98)
            }
        };
        assert_eq!(take_address(at, Wanted::default(), have), Ok(()));
        assert_eq!(
            *tried.lock().unwrap(),
            [at, SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))]
        );
        tried.lock().unwrap().clear();
        let exact = Wanted {
            exact: true,
            ..Wanted::default()
        };
        assert_eq!(take_address(at, exact, have), Err(98));
        assert_eq!(*tried.lock().unwrap(), [at]);
    }
}
