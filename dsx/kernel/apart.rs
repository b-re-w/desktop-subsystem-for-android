//! A port that the guest has at every address, while a program of the host has it at localhost.
//!
//! The guest's network is not the host's localhost, so the guest gets the port all the same, and
//! every host answers alike:
//!
//! - One socket for every address is asked for first, and is all there is when the host gives it and
//!   no other program has the port there. Windows gives it beside some that do, so they are asked for
//!   by themselves ([`unseen`]).
//! - After a refusal the port is asked for at each address of the computer's by itself. One that is
//!   refused at an address of a network is a refusal for the guest (`EADDRINUSE`), and so is
//!   another program that has every address, whether or not the host lets the two be side by side.
//!   At localhost a refusal is none: that address stays the host's program's.
//! - The guest sees one socket still: [`crate::listens`] and [`crate::datagrams`] put what comes to
//!   the sockets into one queue.
//! - When the host tells of a change of its networks, a socket is made for each address that came,
//!   and that of one that went is let go of. A port that a program of the host has at the new
//!   address by then stays that program's, as the guest was told long ago that it has the port. The
//!   other addresses go on, and that one is asked for again at the next change. No process is asked
//!   for a socket there while the program still has it, which it mostly does at localhost: this
//!   process looks first (`is_taken` of the two files below).
//! - A socket is a guest process's own. In a call of a program its thread makes it ([`Make::now`]).
//!   Otherwise nothing waits: the kernel is asked for the programs that have the guest's socket open
//!   ([`Shared::wants`]), and the process of each is asked for one of the host's ([`Later`]). What the
//!   first of them gives is taken. One that never does keeps nothing from the others.
//! - It stays so until the guest closes its socket.
//!
//! What a socket is asked for with, and how it shows that another has every address, is each
//! host's (`own` and `nobody_has` of `sockets.mingw.rs` and `sockets.posix.rs`).

use crate::links::{sockets, Shared};
use crate::networks::Network;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

/// Gives a socket that a guest process made, for IPv6 or for IPv4. It is the caller's to close. With
/// [`io::ErrorKind::WouldBlock`] the process has not made it yet: the call it is for ends with
/// [`WANTED`], and is made again once as many are there as it asked for. Nothing waits here for a
/// process, which may never answer.
pub type Now<'a> = dyn Fn(bool) -> io::Result<usize> + 'a;

/// What is done with a socket that was asked for, or with why there is none ([`is_gone`]).
pub type Done = Box<dyn FnOnce(io::Result<usize>) + Send>;

/// Asks a guest process for a socket, for IPv6 or for IPv4, on any thread and at any time, and does
/// not wait: the process is given what to do with it, which is done once and on any thread.
pub type Later = Arc<dyn Fn(bool, Done) + Send + Sync>;

/// How the process of a program that makes a call makes sockets, while the call lasts and after it.
pub struct Make<'a> {
    pub now: Box<Now<'a>>,
    pub later: Later,
}

/// What a call ends with that asked for more sockets than the process has made ([`Now`]). It has
/// done nothing that stays, or what it did is not done again. It is no error number of the kernel's.
pub const WANTED: i32 = 8192;

/// Whether `why` says that the process is gone, and not what the host said to one that is there.
fn is_gone(why: &io::Error) -> bool {
    use io::ErrorKind::{BrokenPipe, NotFound};
    why.raw_os_error().is_none() && matches!(why.kind(), BrokenPipe | NotFound)
}

/// A socket of the host's, closed unless somebody takes it.
pub(crate) struct Owned(Option<usize>);

impl Owned {
    pub(crate) fn of(socket: usize) -> Self {
        Self(Some(socket))
    }

    pub(crate) fn give(mut self) -> usize {
        self.0.take().expect("it is given once")
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(socket) = self.0.take() {
            sockets::close(socket);
        }
    }
}

/// The kernel's error number for a port that another has (`EADDRINUSE`).
pub(crate) const IN_USE: i32 = 98;
/// The kernel's error number for an address that is not this computer's (`EADDRNOTAVAIL`).
pub(crate) const NO_ADDRESS: i32 = 99;
/// The kernel's error number for a process that gives no socket (`EACCES`).
pub(crate) const NO_SOCKET: i32 = 13;

/// The next of the sockets that `now` gives.
pub(crate) fn next_of(now: &Now, ipv6: bool) -> Result<Owned, i32> {
    now(ipv6).map(Owned::of).map_err(|error| {
        let not_yet = error.raw_os_error().is_none() && error.kind() == io::ErrorKind::WouldBlock;
        if not_yet {
            WANTED
        } else {
            NO_SOCKET
        }
    })
}

/// A socket of each of `kinds`, or why there is none. All are asked for before anything is done with
/// one, so that a call which lacks some has done nothing yet, and says how many it takes: that is
/// [`WANTED`].
pub(crate) fn all_of(
    now: &Now,
    kinds: impl Iterator<Item = bool>,
) -> Result<VecDeque<Result<Owned, i32>>, i32> {
    let made: VecDeque<_> = kinds.map(|ipv6| next_of(now, ipv6)).collect();
    match made.iter().any(|it| matches!(it, Err(WANTED))) {
        true => Err(WANTED),
        false => Ok(made),
    }
}

pub(crate) fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

/// What a socket is asked for its address with.
#[derive(Clone, Copy, Default)]
pub(crate) struct How {
    /// For UDP, not for TCP.
    #[cfg_attr(
        not(any(windows, unix)),
        allow(dead_code, reason = "only a host with sockets asks")
    )]
    pub(crate) datagrams: bool,
    /// Others may have the same address when they want it so too.
    pub(crate) shared: bool,
    /// Whoever asks looks itself whether another has every address ([`sockets::nobody_has`]).
    #[cfg_attr(
        not(target_os = "macos"),
        allow(dead_code, reason = "the others say so without being asked")
    )]
    pub(crate) one_of_all: bool,
}

/// All the addresses that a program may have a port at with one socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Every {
    Ipv4,
    Ipv6,
    /// With a socket for IPv6 that is for IPv4 as well.
    Both,
}

impl Every {
    /// Whether it takes a socket for IPv6.
    pub(crate) fn ipv6(self) -> bool {
        self != Self::Ipv4
    }

    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "the others ask in another way")
    )]
    pub(crate) fn at(self, port: u16) -> SocketAddr {
        match self.ipv6() {
            true => (Ipv6Addr::UNSPECIFIED, port).into(),
            false => (Ipv4Addr::UNSPECIFIED, port).into(),
        }
    }
}

/// Who may have the port of `at` at every address although the host has just given a socket of the
/// guest's that, and `at` stands for all. On Linux the guest's own network would refuse the port
/// beside each of them. A port that the host is to choose is none that another has.
pub(crate) fn unseen(at: SocketAddr, ipv6_alone: bool, shared: bool) -> &'static [Every] {
    if !sockets::BOTH_APART || !at.ip().is_unspecified() || at.port() == 0 {
        return &[];
    }
    match (at.is_ipv6() && !ipv6_alone, shared) {
        (false, _) => &[Every::Both],
        // One that is to be alone was refused beside any.
        (true, false) => &[],
        (true, true) => &[Every::Ipv4, Every::Ipv6],
    }
}

/// Whether no other program has `port` at any of `every`, with a socket of `now` for each.
pub(crate) fn nobody_has(now: &Now, port: u16, every: &[Every], how: How) -> Result<(), i32> {
    let made = all_of(now, every.iter().map(|it| it.ipv6()))?;
    for (every, socket) in every.iter().zip(made) {
        sockets::nobody_has(socket?.give(), port, *every, how).map_err(refusal)?;
    }
    Ok(())
}

/// Whether a refusal of `at` leaves the addresses to be asked for one by one. Where the host refuses
/// a port for connections also while some of who had it before still end, a single address is asked
/// for so, too.
pub(crate) fn may_be(at: SocketAddr, refused: i32, datagrams: bool) -> bool {
    let ending = !datagrams && sockets::ENDING_KEEPS;
    refused == IN_USE && (at.ip().is_unspecified() || ending) && at.port() != 0
}

/// The kinds of addresses, of IPv6 or of IPv4, that a socket at `at` is for.
pub(crate) fn kinds(at: SocketAddr, ipv6_alone: bool) -> impl Iterator<Item = bool> {
    let both = at.ip() == IpAddr::V6(Ipv6Addr::UNSPECIFIED) && !ipv6_alone;
    [false, true]
        .into_iter()
        .filter(move |ipv6| both || *ipv6 == at.is_ipv6())
}

/// What the guest is to be told of an address that it does not get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    /// Others reach the guest there: it has no port without it.
    Network,
    /// Only the host's programs do, and one of them may have it.
    Localhost,
    /// Nothing is sent from it. What is sent to many at once is heard there.
    Hears,
}

/// An address of the computer's that is asked for by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct At {
    pub(crate) at: SocketAddr,
    pub(crate) need: Need,
    /// The host's number for the network it is on.
    pub(crate) network: u32,
}

impl At {
    pub(crate) fn hears(at: SocketAddr) -> Self {
        Self {
            at,
            need: Need::Hears,
            network: 0,
        }
    }
}

/// The addresses a socket at `every`, one that stands for all, has when each is asked for by
/// itself: those of `networks`, in their order, and localhost. With `ipv6_alone` an address of IPv6
/// does not stand for those of IPv4. One that stands for itself is all there is.
pub(crate) fn addresses(every: SocketAddr, ipv6_alone: bool, networks: &[Network]) -> Vec<At> {
    if !every.ip().is_unspecified() {
        return vec![At {
            at: every,
            need: Need::Network,
            network: 0,
        }];
    }
    let port = every.port();
    let kind = |ip: IpAddr| kinds(every, ipv6_alone).any(|ipv6| ipv6 == ip.is_ipv6());
    let mut found: Vec<At> = Vec::new();
    for network in networks.iter().filter(|it| kind(it.address)) {
        let at = match network.address {
            IpAddr::V6(ip) if ip.is_unicast_link_local() => {
                SocketAddrV6::new(ip, port, 0, network.index).into()
            }
            ip => SocketAddr::new(ip, port),
        };
        // The host may have one address on two networks. It is one to a socket.
        if found.iter().all(|it| it.at != at) {
            found.push(At {
                at,
                need: Need::Network,
                network: network.index,
            });
        }
    }
    let localhost = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
    for ip in localhost.into_iter().filter(|ip| kind(*ip)) {
        let at = SocketAddr::new(ip, port);
        if found.iter().all(|it| it.at != at) {
            found.push(At {
                at,
                need: Need::Localhost,
                network: 0,
            });
        }
    }
    found
}

/// What the guest hears of a refusal at one address after `refused` at all of them. Windows does not
/// allow (`EACCES`) what another keeps for itself at every address.
pub(crate) fn refusal(refused: i32) -> i32 {
    if refused == NO_SOCKET {
        IN_USE
    } else {
        refused
    }
}

/// The host's networks as it says them now.
pub(crate) fn networks() -> Result<Vec<Network>, i32> {
    #[cfg(test)]
    if let Some(networks) = tests::networks() {
        return Ok(networks);
    }
    crate::networks::host_now().map_err(sockets::number_of)
}

/// The sockets of one of the guest's, each with its address.
pub(crate) struct Parts<T>(Vec<(At, T)>);

impl<T> Default for Parts<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Parts<T> {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &(At, T)> {
        self.0.iter()
    }

    pub(crate) fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.0.drain(..).map(|it| it.1)
    }

    /// Lets go of the sockets for which `stays` does not hold.
    pub(crate) fn keep(&mut self, stays: impl Fn(&At, &T) -> bool, mut let_go: impl FnMut(T)) {
        let (kept, gone) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(|it| stays(&it.0, &it.1));
        self.0 = kept;
        for (_, it) in gone {
            let_go(it);
        }
    }

    pub(crate) fn push(&mut self, at: At, it: T) {
        self.0.push((at, it));
    }

    pub(crate) fn has(&self, at: &At) -> bool {
        self.0.iter().any(|it| it.0 == *at)
    }

    /// Lets go of those that are at none of `wanted`, and returns where there is none yet.
    pub(crate) fn missing(&mut self, mut wanted: Vec<At>, let_go: impl FnMut(T)) -> Vec<At> {
        self.keep(|at, _| wanted.contains(at), let_go);
        wanted.retain(|at| !self.has(at));
        wanted
    }

    /// The one socket that what goes to `to` can go out from, when there is no choice.
    fn only(&self, to: SocketAddr, network: u32) -> Option<&(At, T)> {
        let ip = to.ip().to_canonical();
        let mut kind = (self.iter())
            .filter(|(it, _)| it.need != Need::Hears && it.at.is_ipv4() == ip.is_ipv4());
        if ip.is_loopback() {
            return kind.find(|(it, _)| it.at.ip().is_loopback());
        }
        let mut kind = kind.filter(|(it, _)| it.need == Need::Network);
        let (network, near) = match (to, ip) {
            (SocketAddr::V6(to), IpAddr::V6(ip)) if ip.is_unicast_link_local() => {
                (to.scope_id(), true)
            }
            (SocketAddr::V6(to), _) if to.scope_id() != 0 => (to.scope_id(), false),
            _ => (network, false),
        };
        if network != 0 {
            let link_local = |it: &At| match it.at.ip() {
                IpAddr::V6(ip) => ip.is_unicast_link_local(),
                IpAddr::V4(_) => false,
            };
            return kind.find(|(it, _)| it.network == network && (!near || link_local(it)));
        }
        let first = kind.next()?;
        kind.next().is_none().then_some(first)
    }

    /// The socket that a datagram to `to` goes out from, on `network` if that is not 0: the one with
    /// the address that the host would choose, which `route` says.
    pub(crate) fn sender(
        &self,
        to: SocketAddr,
        network: u32,
        route: impl FnOnce(SocketAddr) -> Option<IpAddr>,
    ) -> Option<&(At, T)> {
        if let Some(only) = self.only(to, network) {
            return Some(only);
        }
        let from = route(to).map(|ip| ip.to_canonical());
        let ipv4 = to.ip().to_canonical().is_ipv4();
        (self.iter())
            .find(|(it, _)| it.need != Need::Hears && Some(it.at.ip()) == from)
            // The host's own order has the network it would rather go by first.
            .or_else(|| {
                self.iter()
                    .find(|(it, _)| it.need == Need::Network && it.at.is_ipv4() == ipv4)
            })
    }

    /// Whether an answer to `from`, which was heard at `at`, goes out from there without anybody
    /// having to know.
    pub(crate) fn answers(&self, from: SocketAddr, at: &At) -> bool {
        self.only(from, 0).is_some_and(|it| it.0 == *at)
    }
}

/// The address the host would send from to `to`. Nothing is sent.
pub(crate) fn route(to: SocketAddr) -> Option<IpAddr> {
    let anyone: IpAddr = match to {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let asks = UdpSocket::bind((anyone, 0)).ok()?;
    asks.set_broadcast(true).ok()?;
    asks.connect(to).ok()?;
    Some(asks.local_addr().ok()?.ip())
}

/// How many others a socket knows for having asked at another address than its answers would go out
/// from by themselves: the newest, each in place of the oldest.
const ASKED: usize = 1024;

/// Which address others asked at, for those whose answer would leave from another.
#[derive(Default)]
pub(crate) struct Asked {
    at: BTreeMap<SocketAddr, SocketAddr>,
    order: VecDeque<SocketAddr>,
}

impl Asked {
    /// `from` asked at `at`. Nothing is kept when its answer goes out from there `anyway`.
    pub(crate) fn keep(&mut self, from: SocketAddr, at: SocketAddr, anyway: bool) {
        if let Some(known) = self.at.get_mut(&from) {
            *known = at;
        } else if !anyway {
            if self.order.len() == ASKED {
                if let Some(oldest) = self.order.pop_front() {
                    self.at.remove(&oldest);
                }
            }
            self.order.push_back(from);
            self.at.insert(from, at);
        }
    }

    pub(crate) fn get(&self, to: SocketAddr) -> Option<SocketAddr> {
        self.at.get(&to).copied()
    }
}

/// What one of the guest's sockets asks for its host's with.
pub(crate) struct Asks {
    pub(crate) number: u64,
    pub(crate) links: Weak<Shared>,
    /// The address the guest has.
    pub(crate) at: SocketAddr,
    ipv6_alone: bool,
    how: How,
    /// It is of the process that made a socket last, or asked for who came.
    later: Mutex<Later>,
    left: Mutex<Left>,
}

/// The addresses at which a socket is still to be asked for.
#[derive(Default)]
struct Left {
    at: Vec<At>,
    /// The guest processes that were asked for a socket and have not answered. Each is asked for one at
    /// a time, however often the networks change meanwhile.
    asked: Vec<u64>,
    /// The kernel is to find the programs that have the socket open, and has not yet.
    wanted: bool,
}

impl Left {
    /// What the process `of` is to be asked for next, for IPv6 or not.
    fn next(&mut self, of: u64) -> Option<bool> {
        self.asked.retain(|&it| it != of);
        let next = self.at.first()?.at.is_ipv6();
        self.asked.push(of);
        Some(next)
    }
}

impl Asks {
    pub(crate) fn new(
        links: &Arc<Shared>,
        at: SocketAddr,
        ipv6_alone: bool,
        how: How,
        later: Later,
    ) -> Self {
        Self {
            number: links.number(),
            links: Arc::downgrade(links),
            at,
            ipv6_alone,
            how,
            later: Mutex::new(later),
            left: Mutex::default(),
        }
    }

    pub(crate) fn kinds(&self) -> impl Iterator<Item = bool> {
        kinds(self.at, self.ipv6_alone)
    }

    pub(crate) fn addresses(&self, networks: &[Network]) -> Vec<At> {
        addresses(self.at, self.ipv6_alone, networks)
    }

    /// The addresses of localhost that it stands for.
    pub(crate) fn localhost(&self) -> &'static [IpAddr] {
        crate::localhost::addresses(self.at.ip(), self.ipv6_alone)
    }

    /// Nobody waits for a process with that held.
    pub(crate) fn later(&self) -> Later {
        locked(&self.later).clone()
    }

    pub(crate) fn made_by(&self, later: Later) {
        *locked(&self.later) = later;
    }

    /// Whether the kernel has yet to find a program for what this wants.
    pub(crate) fn is_wanting(&self) -> bool {
        locked(&self.left).wanted
    }

    /// Whether sockets are missing that some process is to make, whether it was asked or not.
    pub(crate) fn is_behind(&self) -> bool {
        let left = locked(&self.left);
        left.wanted || !left.at.is_empty()
    }

    /// Whether another program has `at` now, so that no process is to be asked for a socket there.
    pub(crate) fn is_taken(&self, at: &At) -> bool {
        // Many may have one where what is sent to many is heard.
        at.need != Need::Hears && sockets::is_taken(at.at, self.how)
    }

    /// Has the kernel find the programs that have the guest's socket open ([`adopt`]). With `raise` it
    /// is not looking already.
    pub(crate) fn want(&self, raise: bool) {
        locked(&self.left).wanted = true;
        if let Some(links) = self.links.upgrade() {
            links.wants(self.number, raise);
        }
    }

    /// Whether the process that was asked is gone, for which another is looked for then.
    pub(crate) fn lost(&self, why: &io::Error) -> bool {
        let gone = is_gone(why);
        if gone {
            self.want(true);
        }
        gone
    }
}

/// One socket of the guest's that is several of the host's.
pub(crate) trait Several: Send + Sync + 'static {
    fn this(&self) -> Weak<Self>;

    fn asks(&self) -> &Asks;

    /// Lets go of what is at no address of `networks`, and returns where a socket is to be asked for.
    fn missing(&self, networks: &[Network]) -> Vec<At>;

    /// Whether a socket at `at` would be made for nothing.
    fn is_taken(&self, at: &At) -> bool {
        self.asks().is_taken(at)
    }

    /// Has `socket` be at `at`, unless there is one or none is wanted any more, and tells the kernel
    /// of it with `tell`. Whether that shows that no other program has every address. An address
    /// that is to be asked for once more goes into `again`.
    fn have(&self, at: &At, socket: Owned, again: &mut Vec<At>, tell: bool) -> Result<bool, i32>;

    /// One is missing for another reason than a program that has the address, so that it may be had
    /// before the networks change again.
    fn lacks(&self);

    /// The process of `later` has the guest's socket. It was asked for nothing before when it is
    /// `new`: others that were asked may never answer.
    fn adopted(&self, _later: &Later, _new: bool) {}
}

/// Where a process is to be asked for a socket, of what is missing on `networks`.
fn to_ask<T: Several>(it: &T, networks: &[Network]) -> Vec<At> {
    let mut missing = it.missing(networks);
    missing.retain(|at| !it.is_taken(at));
    missing
}

/// Has a socket at each address there is now, which `now` makes. With `first` the guest waits for the
/// answer: a refusal at an address of a network is the guest's. Otherwise the others go on without
/// that one. After [`WANTED`] it is to be called again: with `first` from the beginning, by one that
/// let go of what it had.
pub(crate) fn fill<T: Several>(it: &T, now: &Now, first: bool) -> Result<(), i32> {
    let asks = it.asks();
    let mut left = match networks() {
        Ok(networks) => it.missing(&networks),
        Err(error) if first => return Err(error),
        // They stay as they are until the host says more.
        Err(_) => return Ok(()),
    };
    let wanted = left.clone();
    if !first {
        left.retain(|at| !it.is_taken(at));
    }
    let mut made = all_of(now, left.iter().map(|it| it.at.is_ipv6()))?;
    locked(&asks.left).wanted = false;
    let mut shown = [false; 2];
    let mut next = 0;
    while let Some(at) = left.get(next).copied() {
        next += 1;
        let ipv6 = at.at.is_ipv6();
        // An address that is asked for once more has none yet.
        let socket = made.pop_front().unwrap_or_else(|| next_of(now, ipv6));
        let had = socket.and_then(|made| it.have(&at, made, &mut left, !first));
        match had {
            Err(WANTED) => {
                it.lacks();
                return Err(WANTED);
            }
            Ok(alone) => shown[usize::from(ipv6)] |= alone,
            // The computer has just left that network, or is not on it yet: it tells of that.
            Err(NO_ADDRESS) => {}
            Err(error) if first && at.need == Need::Network => return Err(error),
            Err(IN_USE) => {}
            Err(_) => it.lacks(),
        }
    }
    // What a process was asked for before is there now.
    (locked(&asks.left).at).retain(|at| !wanted.contains(at));
    if first {
        let mut every: Vec<Every> = (asks.kinds())
            .filter(|&ipv6| !shown[usize::from(ipv6)])
            .map(|ipv6| if ipv6 { Every::Ipv6 } else { Every::Ipv4 })
            .collect();
        if sockets::BOTH_APART && !every.is_empty() {
            every.push(Every::Both);
        }
        nobody_has(now, asks.at.port(), &every, asks.how)?;
    }
    Ok(())
}

/// Lets go of the addresses that went, and has sockets at those that came once a process was found
/// that makes them and it did ([`adopt`]). This waits for none. For `raise`, see [`Asks::want`].
pub(crate) fn follow<T: Several>(it: &T, raise: bool) {
    let Ok(networks) = networks() else {
        return;
    };
    let missing = to_ask(it, &networks);
    // What a process was asked for may not be wanted any more.
    (locked(&it.asks().left).at).retain(|at| missing.contains(at));
    if !missing.is_empty() {
        it.asks().want(raise);
    }
}

/// Asks the process `of`, which `later` is of, for what is missing, unless it was asked already.
fn adopt<T: Several>(it: &T, of: u64, later: Later) {
    let asks = it.asks();
    let (next, new) = {
        // Held while the host is asked, so that whoever asked last is heard last.
        let mut left = locked(&asks.left);
        left.wanted = false;
        if let Ok(networks) = networks() {
            left.at = to_ask(it, &networks);
        }
        match left.asked.contains(&of) {
            true => (None, false),
            false => (left.next(of), true),
        }
    };
    if let Some(ipv6) = next {
        ask(it, of, later.clone(), ipv6);
    }
    it.adopted(&later, new);
}

fn ask<T: Several>(it: &T, of: u64, later: Later, ipv6: bool) {
    let who = it.this();
    let next = later.clone();
    later(
        ipv6,
        Box::new(move |made| {
            let made = made.map(Owned::of);
            if let Some(it) = who.upgrade() {
                came(&*it, of, next, ipv6, made);
            }
        }),
    );
}

/// The process `of` answered.
fn came<T: Several>(it: &T, of: u64, later: Later, ipv6: bool, made: io::Result<Owned>) {
    let asks = it.asks();
    let socket = match made {
        Ok(socket) => socket,
        Err(why) => {
            let missing = {
                let mut left = locked(&asks.left);
                left.asked.retain(|&it| it != of);
                !left.at.is_empty()
            };
            if missing && !asks.lost(&why) {
                it.lacks();
            }
            return;
        }
    };
    asks.made_by(later.clone());
    let at = {
        let left = locked(&asks.left);
        left.at.iter().find(|it| it.at.is_ipv6() == ipv6).copied()
    };
    let mut again = Vec::new();
    if let Some(at) = at {
        match it.have(&at, socket, &mut again, true) {
            Ok(_) | Err(IN_USE | NO_ADDRESS) => {}
            Err(_) => it.lacks(),
        }
    } else {
        // Another had it by then, and may not answer again.
        it.adopted(&later, true);
    }
    let next = {
        let mut left = locked(&asks.left);
        left.at.retain(|it| Some(*it) != at);
        left.at.extend(again);
        left.next(of)
    };
    if let Some(ipv6) = next {
        ask(it, of, later, ipv6);
    }
}

/// Whoever has sockets at each address, and is told when the host's networks changed. Neither call
/// waits for a process.
pub(crate) trait Follower: Send + Sync {
    fn networks_changed(&self);

    /// The process `of`, which `later` is of and which has the socket, is to make what this wants.
    fn adopt(&self, of: u64, later: Later);

    /// Whether this lacks a socket that some process is to make.
    fn is_behind(&self) -> bool;
}

impl<T: Several> Follower for T {
    fn networks_changed(&self) {
        follow(self, false);
    }

    fn adopt(&self, of: u64, later: Later) {
        adopt(self, of, later);
    }

    fn is_behind(&self) -> bool {
        self.asks().is_behind()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::networks::Kind;
    use std::cell::RefCell;

    thread_local! {
        /// The networks the host is on for a test, on its thread.
        static NETWORKS: RefCell<Option<Vec<Network>>> = const { RefCell::new(None) };
    }

    pub(super) fn networks() -> Option<Vec<Network>> {
        NETWORKS.with_borrow(Clone::clone)
    }

    /// The host is on networks where it has these addresses, one each, to this thread. Each network
    /// keeps its number while others come and go, as on a computer: an address on a network of another
    /// number is another one, whose socket is asked for again.
    #[cfg(any(windows, target_os = "linux"))]
    fn host_is_at(addresses: &[&str]) {
        let number = |it: &str| it.parse::<Ipv4Addr>().unwrap().octets()[3];
        let networks = (addresses.iter())
            .map(|it| network(it, number(it).into()))
            .collect();
        NETWORKS.set(Some(networks));
    }

    fn network(address: &str, index: u32) -> Network {
        Network {
            address: address.parse().unwrap(),
            prefix: 24,
            index,
            mtu: 1500,
            kind: Kind::Wired,
            gateway: None,
            temporary: false,
            deprecated: false,
        }
    }

    fn at(address: &str) -> SocketAddr {
        address.parse().unwrap()
    }

    fn found(every: &str, ipv6_alone: bool, networks: &[Network]) -> Vec<(String, Need)> {
        addresses(at(every), ipv6_alone, networks)
            .into_iter()
            .map(|it| (it.at.to_string(), it.need))
            .collect()
    }

    /// Sockets at the addresses of `networks`, each its own number.
    /// One socket of the guest's whose sockets of the host's are only the addresses they are at.
    struct Fake {
        this: Weak<Self>,
        asks: Asks,
        parts: Mutex<Parts<String>>,
        let_go: Mutex<Vec<String>>,
        /// Where the host says no, and how.
        refused: Mutex<Option<(&'static str, i32)>>,
        lacks: Mutex<bool>,
    }

    impl Several for Fake {
        fn this(&self) -> Weak<Self> {
            self.this.clone()
        }

        fn asks(&self) -> &Asks {
            &self.asks
        }

        fn missing(&self, networks: &[Network]) -> Vec<At> {
            let wanted = self.asks.addresses(networks);
            locked(&self.parts).missing(wanted, |it| locked(&self.let_go).push(it))
        }

        fn have(&self, at: &At, socket: Owned, _: &mut Vec<At>, _: bool) -> Result<bool, i32> {
            // Nothing is done with it.
            drop(socket);
            let ip = at.at.ip().to_string();
            if let Some((_, why)) = locked(&self.refused).filter(|it| it.0 == ip) {
                return Err(why);
            }
            locked(&self.parts).push(*at, ip);
            Ok(true)
        }

        fn lacks(&self) {
            *locked(&self.lacks) = true;
        }

        /// Nothing of it is the host's.
        fn is_taken(&self, _: &At) -> bool {
            false
        }
    }

    /// A socket of the host's that nothing is done with.
    fn some_socket() -> usize {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        #[cfg(windows)]
        let socket = std::os::windows::io::IntoRawSocket::into_raw_socket(socket);
        #[cfg(unix)]
        let socket = std::os::fd::IntoRawFd::into_raw_fd(socket);
        socket as usize
    }

    impl Fake {
        fn new(every: &str) -> Arc<Self> {
            Arc::new_cyclic(|this| Self {
                this: this.clone(),
                asks: Asks {
                    number: 1,
                    links: Weak::new(),
                    at: at(every),
                    ipv6_alone: false,
                    how: How::default(),
                    later: Mutex::new(Arc::new(|_, done| done(Ok(some_socket())))),
                    left: Mutex::default(),
                },
                parts: Mutex::default(),
                let_go: Mutex::default(),
                refused: Mutex::default(),
                lacks: Mutex::default(),
            })
        }

        /// Its sockets when it asks for them on `networks`.
        fn fill(&self, networks: &[Network], first: bool) -> Result<(), i32> {
            NETWORKS.set(Some(networks.to_vec()));
            fill(self, &|_| Ok(some_socket()), first)
        }

        fn has(&self) -> Vec<String> {
            let parts = locked(&self.parts);
            parts.iter().map(|it| it.1.clone()).collect()
        }
    }

    /// The sockets of one that got all it asked for.
    fn parts(every: &str, networks: &[Network]) -> Parts<String> {
        let it = Fake::new(every);
        it.fill(networks, true).unwrap();
        let parts = std::mem::take(&mut *locked(&it.parts));
        parts
    }

    #[test]
    fn fr28_every_address_is_each_of_the_networks_and_localhost() {
        let networks = [
            network("192.0.2.7", 3),
            network("2001:db8::7", 3),
            network("fe80::7", 3),
            network("192.0.2.7", 4),
        ];
        let v4 = [
            ("192.0.2.7:80".to_owned(), Need::Network),
            ("127.0.0.1:80".to_owned(), Need::Localhost),
        ];
        let v6 = [
            ("[2001:db8::7]:80".to_owned(), Need::Network),
            ("[fe80::7%3]:80".to_owned(), Need::Network),
            ("[::1]:80".to_owned(), Need::Localhost),
        ];
        assert_eq!(found("0.0.0.0:80", false, &networks), v4);
        assert_eq!(found("[::]:80", true, &networks), v6);
        let [a, b] = v4;
        let [c, d, e] = v6;
        assert_eq!(found("[::]:80", false, &networks), [a, c, d, b, e]);
    }

    #[test]
    fn fr28_a_refusal_at_a_network_is_the_guests_and_one_at_localhost_is_not() {
        let networks = [network("192.0.2.7", 1), network("198.51.100.7", 2)];
        let refused_at = |refused: &'static str, first| {
            let it = Fake::new("0.0.0.0:80");
            *locked(&it.refused) = Some((refused, IN_USE));
            (it.fill(&networks, first), it.has())
        };
        let both = ["192.0.2.7", "198.51.100.7"].map(str::to_owned).to_vec();
        assert_eq!(refused_at("198.51.100.7", true).0, Err(IN_USE));
        assert_eq!(refused_at("127.0.0.1", true), (Ok(()), both));
        // Later the others go on.
        let others = ["192.0.2.7", "127.0.0.1"].map(str::to_owned).to_vec();
        assert_eq!(refused_at("198.51.100.7", false), (Ok(()), others));
    }

    #[test]
    fn fr28_the_sockets_follow_the_addresses_and_the_others_stay() {
        let it = Fake::new("0.0.0.0:80");
        it.fill(&[network("192.0.2.7", 1)], true).unwrap();
        NETWORKS.set(Some(vec![network("198.51.100.7", 2)]));
        let later = it.asks.later();
        it.networks_changed();
        // What is gone goes at once, and what came waits for a process.
        assert_eq!(*locked(&it.let_go), ["192.0.2.7"]);
        assert_eq!(it.has(), ["127.0.0.1"]);
        assert!(it.asks.is_wanting());
        it.adopt(1, later.clone());
        assert_eq!(it.has(), ["127.0.0.1", "198.51.100.7"]);
        assert!(!it.asks.is_behind() && !*locked(&it.lacks));
        // What is no refusal is asked for again before the networks change.
        NETWORKS.set(Some(vec![network("192.0.2.7", 1)]));
        for (why, again) in [(IN_USE, false), (NO_SOCKET, true)] {
            *locked(&it.refused) = Some(("192.0.2.7", why));
            it.networks_changed();
            it.adopt(1, later.clone());
            assert_eq!(it.has(), ["127.0.0.1"]);
            assert_eq!(*locked(&it.lacks), again);
        }
    }

    #[test]
    fn fr28_a_datagram_leaves_from_the_address_the_host_would_choose() {
        let networks = [
            network("192.0.2.7", 1),
            network("198.51.100.7", 2),
            network("2001:db8::7", 1),
            network("fe80::7", 1),
            network("fe80::7", 2),
        ];
        let parts = parts("[::]:80", &networks);
        let from = |to: &str, network, route: Option<&str>| {
            let route = route.map(|it| it.parse().unwrap());
            parts
                .sender(at(to), network, |_| route)
                .map(|it| it.0.at.to_string())
        };
        let is = |it: &str| Some(it.to_owned());
        assert_eq!(
            from("203.0.113.1:9", 0, Some("198.51.100.7")),
            is("198.51.100.7:80")
        );
        assert_eq!(from("203.0.113.1:9", 0, None), is("192.0.2.7:80"));
        assert_eq!(from("224.0.0.251:9", 2, None), is("198.51.100.7:80"));
        assert_eq!(from("[fe80::1%2]:9", 0, None), is("[fe80::7%2]:80"));
        assert_eq!(
            from("[2001:db8::1]:9", 0, Some("2001:db8::7")),
            is("[2001:db8::7]:80")
        );
        assert_eq!(from("127.0.0.1:9", 0, None), is("127.0.0.1:80"));
    }

    #[test]
    fn fr28_only_who_would_be_answered_from_another_address_is_kept_and_not_without_end() {
        let one = parts("0.0.0.0:80", &[network("192.0.2.7", 1)]);
        let first = one.iter().next().unwrap().0;
        assert!(one.answers(at("203.0.113.1:9"), &first));
        let two = parts(
            "0.0.0.0:80",
            &[network("192.0.2.7", 1), network("192.0.2.8", 1)],
        );
        assert!(!two.answers(at("192.0.2.9:9"), &two.iter().nth(1).unwrap().0));

        let mut asked = Asked::default();
        let here = at("192.0.2.8:80");
        asked.keep(at("192.0.2.9:9"), here, true);
        assert_eq!(asked.get(at("192.0.2.9:9")), None);
        for port in 1..=ASKED as u16 + 1 {
            asked.keep(SocketAddr::new([192, 0, 2, 9].into(), port), here, false);
        }
        assert_eq!(asked.get(at("192.0.2.9:1")), None);
        assert_eq!(asked.get(at("192.0.2.9:2")), Some(here));
        assert_eq!((asked.at.len(), asked.order.len()), (ASKED, ASKED));
        // Who asks at the other address now is answered from there.
        asked.keep(at("192.0.2.9:2"), first.at, true);
        assert_eq!(asked.get(at("192.0.2.9:2")), Some(first.at));
    }

    /// The guest's sockets beside programs of the host. macOS has no address but one for itself.
    #[cfg(any(windows, target_os = "linux"))]
    mod on_the_host {
        use super::*;
        use crate::datagrams::{Wanted, AGAIN};
        use crate::links::{Links, BYTES};
        use std::net::{TcpListener, TcpStream};
        use std::sync::mpsc::{channel, Receiver};
        use std::time::{Duration, Instant};

        const SOON: Duration = Duration::from_secs(10);
        /// Addresses that a computer has for itself, and that stand for those of its networks here.
        const HERE: &str = "127.0.0.2";
        const THERE: &str = "127.0.0.3";

        /// A socket as a guest process makes one.
        #[cfg(windows)]
        fn socket(ipv6: bool, datagrams: bool) -> usize {
            use windows_sys::Win32::Networking::WinSock as winsock;
            crate::links::sockets::ready();
            let family = if ipv6 {
                winsock::AF_INET6
            } else {
                winsock::AF_INET
            };
            let kind = if datagrams {
                winsock::SOCK_DGRAM
            } else {
                winsock::SOCK_STREAM
            };
            let how = winsock::WSA_FLAG_OVERLAPPED | winsock::WSA_FLAG_NO_HANDLE_INHERIT;
            // SAFETY: the call takes values only.
            let socket =
                unsafe { winsock::WSASocketW(family.into(), kind, 0, std::ptr::null(), 0, how) };
            assert_ne!(socket, winsock::INVALID_SOCKET);
            socket
        }

        #[cfg(target_os = "linux")]
        fn socket(ipv6: bool, datagrams: bool) -> usize {
            let family = if ipv6 { libc::AF_INET6 } else { libc::AF_INET };
            let kind = if datagrams {
                libc::SOCK_DGRAM
            } else {
                libc::SOCK_STREAM
            };
            // SAFETY: the call takes values only.
            let socket = unsafe { libc::socket(family, kind | libc::SOCK_CLOEXEC, 0) };
            assert_ne!(socket, -1);
            socket as usize
        }

        fn make(datagrams: bool) -> Option<Make<'static>> {
            let made = move |ipv6| Ok(socket(ipv6, datagrams));
            Some(Make {
                now: Box::new(made),
                later: Arc::new(move |ipv6, done: Done| done(made(ipv6))),
            })
        }

        fn later(datagrams: bool) -> Later {
            make(datagrams).unwrap().later
        }

        /// A process that answers when the test has it do so.
        #[derive(Clone, Default)]
        struct Silent(Arc<Mutex<Vec<Done>>>);

        impl Silent {
            fn later(&self) -> Later {
                let asked = self.0.clone();
                Arc::new(move |_, done| locked(&asked).push(done))
            }

            fn answers(&self, answer: impl Fn() -> io::Result<usize>) {
                let asked = std::mem::take(&mut *locked(&self.0));
                assert_ne!(asked.len(), 0, "it was asked for nothing");
                for done in asked {
                    done(answer());
                }
            }
        }

        fn gone() -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }

        struct Guest {
            links: Links,
            raised: Receiver<()>,
        }

        impl Guest {
            fn new() -> Self {
                let (raise, raised) = channel();
                let raise = Mutex::new(raise);
                let links = Links::new(&[], move || {
                    let _ = raise.lock().unwrap().send(());
                });
                Self { links, raised }
            }

            fn told(&self) {
                self.raised.recv_timeout(SOON).expect("nobody was told");
                while self.links.news(&mut [0; 4]) > 0 {}
            }

            /// What `look` finds, which it looks for again each time the kernel is told of something.
            fn until<T>(&self, what: &str, mut look: impl FnMut() -> Option<T>) -> T {
                let begun = Instant::now();
                loop {
                    if let Some(found) = look() {
                        return found;
                    }
                    // It may be told of other things without end.
                    let left = SOON.saturating_sub(begun.elapsed());
                    let told = !left.is_zero() && self.raised.recv_timeout(left).is_ok();
                    assert!(told, "within {SOON:?} there was not {what}");
                    while self.links.news(&mut [0; 4]) > 0 {}
                }
            }

            fn bind(&self, at: SocketAddr) -> Result<u64, i32> {
                let first = socket(at.is_ipv6(), false);
                self.links.bind_with(first, at, false, || make(false))
            }

            /// The kernel hears that the networks changed, and which sockets lack one then.
            fn networks_changed(&self) -> Vec<u64> {
                crate::start::asks_for_networks(&self.links);
                self.wanted()
            }

            fn wanted(&self) -> Vec<u64> {
                let mut numbers = [0; 4];
                let count = self.links.wanted(&mut numbers);
                numbers[..count].to_vec()
            }

            /// As the kernel does, which finds a process that answers at once.
            fn changed(&self) {
                for number in self.networks_changed() {
                    self.links.adopt(number, 2, |it| Ok(later(it))).unwrap();
                }
            }

            fn listen(&self, at: SocketAddr) -> u64 {
                let place = self.bind(at).unwrap();
                // One at a single address has the socket for who comes first given.
                let given =
                    self.links.takes_sockets_for_listens() && !self.links.is_apart(place, || None);
                let first = given.then(|| socket(at.is_ipv6(), false));
                self.links.listen(place, first, 8).unwrap();
                place
            }

            /// Waits until somebody came to `place`.
            fn came(&self, place: u64) {
                self.until("a connection", || {
                    (self.links.state(place) & BYTES != 0).then_some(())
                });
            }

            fn accept(&self, place: u64) -> (u64, SocketAddr) {
                self.came(place);
                self.links.accept(place, None).unwrap()
            }

            fn datagrams(&self, at: SocketAddr) -> Result<u64, i32> {
                let exact = Wanted {
                    exact: true,
                    ..Wanted::default()
                };
                let first = socket(at.is_ipv6(), true);
                (self.links).datagrams_with(first, at, exact, || make(true))
            }

            fn next(&self, link: u64) -> (Vec<u8>, SocketAddr) {
                let mut room = [0; 100];
                self.until("a datagram", || match self.links.receive(link, &mut room) {
                    Ok((count, from)) => Some((room[..count].to_vec(), from)),
                    Err(error) => {
                        assert_eq!(error, AGAIN);
                        None
                    }
                })
            }

            fn hears_nothing(&self, link: u64) {
                assert_eq!(self.links.receive(link, &mut [0; 100]), Err(AGAIN));
            }
        }

        /// A program of the host's at localhost alone, and every address of its port.
        fn at_localhost() -> (TcpListener, SocketAddr) {
            let host = TcpListener::bind("127.0.0.1:0").unwrap();
            let every = SocketAddr::from(([0; 4], host.local_addr().unwrap().port()));
            (host, every)
        }

        fn datagrams_at_localhost() -> (UdpSocket, SocketAddr) {
            let host = other("127.0.0.1", 0);
            let every = SocketAddr::from(([0; 4], host.local_addr().unwrap().port()));
            (host, every)
        }

        fn other(ip: &str, port: u16) -> UdpSocket {
            let socket = UdpSocket::bind((ip, port)).unwrap();
            socket.set_read_timeout(Some(SOON)).unwrap();
            socket
        }

        #[test]
        fn fr28_who_comes_to_any_address_comes_to_one_socket_of_the_guests() {
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            let (host, every) = at_localhost();
            let place = guest.listen(every);
            assert_eq!(guest.links.here(place), Some(every));
            assert_eq!(guest.links.state(place), 0);
            let mut came = Vec::new();
            for ip in [THERE, HERE, THERE] {
                came.push((ip, TcpStream::connect((ip, every.port())).unwrap()));
                // The kernel is told of each.
                guest.told();
            }
            // In the order in which they came.
            for (ip, stream) in &came {
                let (link, whose) = guest.accept(place);
                assert_eq!(whose, stream.local_addr().unwrap());
                let here = SocketAddr::new(ip.parse().unwrap(), every.port());
                assert_eq!(guest.links.here(link), Some(here));
                guest.links.close(link);
            }
            assert_eq!(guest.links.state(place), 0);
            // The host's program keeps what it has.
            let local = TcpStream::connect(("127.0.0.1", every.port())).unwrap();
            assert_eq!(host.accept().unwrap().1, local.local_addr().unwrap());
            // Nobody takes the port from the guest, which has it until it gives it up.
            assert!(TcpListener::bind((HERE, every.port())).is_err());
            guest.links.close(place);
            drop(TcpListener::bind((HERE, every.port())).unwrap());
        }

        #[test]
        fn fr28_no_more_wait_for_the_guest_than_it_wants() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_host, every) = at_localhost();
            let place = guest.bind(every).unwrap();
            guest.links.listen(place, None, 1).unwrap();
            let first = TcpStream::connect((HERE, every.port())).unwrap();
            guest.came(place);
            // It waits at the host now, and comes once there is room.
            let second = TcpStream::connect((HERE, every.port())).unwrap();
            for stream in [first, second] {
                assert_eq!(guest.accept(place).1, stream.local_addr().unwrap());
            }
        }

        #[test]
        fn fr28_a_port_another_has_at_a_network_or_everywhere_is_refused() {
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            for ip in [THERE, "0.0.0.0"] {
                let host = TcpListener::bind((ip, 0)).unwrap();
                let port = host.local_addr().unwrap().port();
                let every = SocketAddr::from(([0; 4], port));
                assert_eq!(guest.bind(every), Err(IN_USE), "beside a program at {ip}");
                let six = SocketAddr::from(([0u16; 8], port));
                assert_eq!(guest.bind(six), Err(IN_USE), "beside a program at {ip}");
                drop(host);
                let place = guest.bind(every).expect("nothing of it is left");
                guest.links.close(place);

                let host = other(ip, 0);
                let port = host.local_addr().unwrap().port();
                let every = SocketAddr::from(([0; 4], port));
                assert_eq!(
                    guest.datagrams(every),
                    Err(IN_USE),
                    "beside a program at {ip}"
                );
                drop(host);
                let link = guest.datagrams(every).expect("nothing of it is left");
                guest.links.close(link);
            }
            // Of both kinds, by a socket of the guest's for both.
            let both = Guest::new();
            let place = both.listen(SocketAddr::from(([0u16; 8], 0)));
            let port = both.links.here(place).unwrap().port();
            assert_eq!(guest.bind(([0; 4], port).into()), Err(IN_USE));
        }

        #[test]
        fn fr28_a_listener_follows_the_addresses_and_leaves_a_port_another_has_by_then() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_host, every) = at_localhost();
            let place = guest.listen(every);
            let changed = || guest.changed();
            let reached = |ip: &str| {
                let stream = TcpStream::connect((ip, every.port())).unwrap();
                assert_eq!(guest.accept(place).1, stream.local_addr().unwrap());
            };
            assert!(TcpStream::connect((THERE, every.port())).is_err());

            // A program of the host has the port at the address that comes.
            let another = TcpListener::bind((THERE, every.port())).unwrap();
            host_is_at(&[HERE, THERE]);
            changed();
            let to_it = TcpStream::connect((THERE, every.port())).unwrap();
            assert_eq!(another.accept().unwrap().1, to_it.local_addr().unwrap());
            reached(HERE);

            // It is gone when the networks change again.
            drop((to_it, another));
            changed();
            reached(THERE);
            reached(HERE);

            host_is_at(&[THERE]);
            changed();
            assert!(TcpStream::connect((HERE, every.port())).is_err());
            drop(TcpListener::bind((HERE, every.port())).unwrap());
            reached(THERE);

            // Away from every network and back.
            host_is_at(&[]);
            changed();
            assert!(TcpStream::connect((THERE, every.port())).is_err());
            assert_eq!(guest.links.here(place), Some(every));
            host_is_at(&[HERE]);
            changed();
            reached(HERE);
        }

        #[test]
        fn fr28_the_guest_answers_from_the_address_it_was_asked_at() {
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            let (host, every) = datagrams_at_localhost();
            let port = every.port();
            let link = guest.datagrams(every).unwrap();
            assert_eq!(guest.links.here(link), Some(every));
            guest.hears_nothing(link);
            let asks = other("127.0.0.9", 0);
            let asker = asks.local_addr().unwrap();
            for ip in [THERE, HERE, THERE] {
                asks.send_to(b"who?", (ip, port)).unwrap();
                assert_eq!(guest.next(link), (b"who?".to_vec(), asker));
                guest.links.send(link, Some(asker), b"me").unwrap();
                let mut room = [0; 100];
                let (count, from) = asks.recv_from(&mut room).unwrap();
                assert_eq!(&room[..count], b"me");
                assert_eq!(from, SocketAddr::new(ip.parse().unwrap(), port));
            }
            guest.hears_nothing(link);
            // The host's program keeps what it has.
            asks.send_to(b"host", ("127.0.0.1", port)).unwrap();
            assert_eq!(host.recv_from(&mut [0; 100]).unwrap(), (4, asker));
            guest.hears_nothing(link);
        }

        #[test]
        fn fr28_datagrams_to_any_address_are_heard_in_the_order_the_host_told_of_them() {
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            let (_host, every) = datagrams_at_localhost();
            let link = guest.datagrams(every).unwrap();
            guest.hears_nothing(link);
            let asks = other("127.0.0.9", 0);
            for (ip, bytes) in [(THERE, b"1"), (HERE, b"2")] {
                asks.send_to(bytes, (ip, every.port())).unwrap();
                guest.told();
            }
            for bytes in [b"1", b"2"] {
                assert_eq!(guest.next(link).0, bytes);
            }
            guest.hears_nothing(link);
        }

        #[test]
        fn fr28_a_socket_for_one_other_side_hears_its_refusals_and_no_other() {
            const REFUSED: i32 = 111;
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            let (_host, every) = datagrams_at_localhost();
            let port = every.port();
            let link = guest.datagrams(every).unwrap();
            guest.hears_nothing(link);
            let asks = other("127.0.0.9", 0);
            let asker = asks.local_addr().unwrap();
            asks.send_to(b"who?", (THERE, port)).unwrap();
            guest.next(link);
            guest.links.peer(link, Some(asker)).unwrap();
            let here = SocketAddr::new(THERE.parse().unwrap(), port);
            assert_eq!(guest.links.here(link), Some(here));
            // Its other addresses are not the guest's as long, and what comes there is not either.
            let another = other(HERE, port);
            guest.links.send(link, None, b"me").unwrap();
            assert_eq!(asks.recv_from(&mut [0; 100]).unwrap(), (2, here));
            drop(asks);
            guest.links.send(link, None, b"anybody?").unwrap();
            let refused = loop {
                match guest.links.receive(link, &mut [0; 100]) {
                    Err(AGAIN) => guest.told(),
                    other => break other,
                }
            };
            assert_eq!(refused, Err(REFUSED));
            guest.hears_nothing(link);

            // For everybody again, it has each address that nobody else took.
            guest.links.peer(link, None).unwrap();
            assert_eq!(guest.links.here(link), Some(every));
            guest.hears_nothing(link);
            let asks = other("127.0.0.9", 0);
            asks.send_to(b"another's", (HERE, port)).unwrap();
            assert_eq!(another.recv_from(&mut [0; 100]).unwrap().0, 9);
            asks.send_to(b"again", (THERE, port)).unwrap();
            assert_eq!(guest.next(link).0, b"again");
            // One that is for nobody alone does not hear that nobody was there.
            let nobody = other("127.0.0.9", 0).local_addr().unwrap();
            guest.links.send(link, Some(nobody), b"anybody?").unwrap();
            asks.send_to(b"later", (THERE, port)).unwrap();
            assert_eq!(guest.next(link).0, b"later");
        }

        #[test]
        fn fr28_datagrams_follow_the_addresses() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_host, every) = datagrams_at_localhost();
            let link = guest.datagrams(every).unwrap();
            guest.hears_nothing(link);
            let changed = || guest.changed();
            let asks = other("127.0.0.9", 0);
            let another = other(THERE, every.port());
            host_is_at(&[HERE, THERE]);
            changed();
            asks.send_to(b"another's", (THERE, every.port())).unwrap();
            assert_eq!(another.recv_from(&mut [0; 100]).unwrap().0, 9);
            drop(another);
            host_is_at(&[THERE]);
            changed();
            guest.hears_nothing(link);
            asks.send_to(b"there", (THERE, every.port())).unwrap();
            assert_eq!(guest.next(link).0, b"there");
            drop(UdpSocket::bind((HERE, every.port())).expect("the guest let go of it"));
        }

        /// Two programs, one of which does not answer, and its process ends then.
        #[test]
        fn nfr5_a_process_that_does_not_answer_keeps_no_other_from_an_address() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_one, first) = at_localhost();
            let (_two, second) = at_localhost();
            let (_three, third) = datagrams_at_localhost();
            let stuck = guest.listen(first);
            let quick = guest.listen(second);
            let link = guest.datagrams(third).unwrap();
            guest.hears_nothing(link);
            let reached = |place, port| {
                let stream = TcpStream::connect((THERE, port)).unwrap();
                assert_eq!(guest.accept(place).1, stream.local_addr().unwrap());
            };

            host_is_at(&[HERE, THERE]);
            assert_eq!(guest.networks_changed(), [stuck, quick, link]);
            let silent = Silent::default();
            (guest.links)
                .adopt(stuck, 1, |_| Ok(silent.later()))
                .unwrap();
            for number in [quick, link] {
                guest.links.adopt(number, 2, |it| Ok(later(it))).unwrap();
            }
            reached(quick, second.port());
            let asks = other("127.0.0.9", 0);
            asks.send_to(b"there", (THERE, third.port())).unwrap();
            assert_eq!(guest.next(link).0, b"there");
            assert!(TcpStream::connect((THERE, first.port())).is_err());

            // It is asked once, however often the networks change, and others still have theirs.
            host_is_at(&[THERE]);
            assert_eq!(guest.networks_changed(), [stuck]);
            (guest.links)
                .adopt(stuck, 1, |_| Ok(silent.later()))
                .unwrap();
            assert_eq!(locked(&silent.0).len(), 1);
            reached(quick, second.port());

            // It ends. Another program has the socket too, and its process makes what is missing.
            assert_eq!(guest.wanted(), []);
            silent.answers(gone);
            assert_eq!(guest.wanted(), [stuck]);
            // A process that is known to be gone is passed over.
            let known = guest
                .links
                .adopt(stuck, 2, |_| Err(io::ErrorKind::NotFound.into()));
            assert!(known.is_err() && guest.links.is_behind(stuck));
            guest.links.adopt(stuck, 2, |it| Ok(later(it))).unwrap();
            assert!(!guest.links.is_behind(stuck));
            reached(stuck, first.port());
        }

        /// Localhost is all that is missing, and no process is asked while the host's program has it.
        #[test]
        fn fr28_localhost_is_asked_for_only_once_the_program_there_is_gone() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (one, first) = at_localhost();
            let (two, second) = datagrams_at_localhost();
            let (place, link) = (guest.listen(first), guest.datagrams(second).unwrap());
            guest.hears_nothing(link);
            host_is_at(&[HERE, THERE]);
            guest.changed();
            assert!(!guest.links.is_behind(place) && !guest.links.is_behind(link));
            host_is_at(&[HERE]);
            assert_eq!(guest.networks_changed(), []);

            drop((one, two));
            guest.changed();
            let stream = TcpStream::connect(("127.0.0.1", first.port())).unwrap();
            assert_eq!(guest.accept(place).1, stream.local_addr().unwrap());
            let asks = other("127.0.0.1", 0);
            asks.send_to(b"local", ("127.0.0.1", second.port()))
                .unwrap();
            assert_eq!(guest.next(link).0, b"local");
            assert_eq!(guest.networks_changed(), []);
        }

        /// What a process was asked for and did not make is not missing once the address went.
        #[test]
        fn nfr5_a_socket_lacks_nothing_once_the_address_went_that_its_process_was_asked_for() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_one, every) = at_localhost();
            let place = guest.listen(every);
            host_is_at(&[HERE, THERE]);
            assert_eq!(guest.networks_changed(), [place]);
            let silent = Silent::default();
            (guest.links)
                .adopt(place, 1, |_| Ok(silent.later()))
                .unwrap();
            assert!(guest.links.is_behind(place));
            host_is_at(&[HERE]);
            assert_eq!(guest.networks_changed(), []);
            assert!(!guest.links.is_behind(place));
        }

        /// Two programs have one socket, and the process of the first does not answer.
        #[test]
        fn nfr5_a_process_that_does_not_answer_keeps_no_address_from_who_shares_its_socket() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_one, first) = at_localhost();
            let (_two, second) = datagrams_at_localhost();
            let place = guest.listen(first);
            let link = guest.datagrams(second).unwrap();
            guest.hears_nothing(link);
            host_is_at(&[HERE, THERE]);
            let silent = Silent::default();
            assert_eq!(guest.networks_changed(), [place, link]);
            for number in [place, link] {
                (guest.links)
                    .adopt(number, 1, |_| Ok(silent.later()))
                    .unwrap();
                assert!(guest.links.is_behind(number));
                (guest.links).adopt(number, 2, |it| Ok(later(it))).unwrap();
                assert!(!guest.links.is_behind(number));
            }
            let reached = || {
                let stream = TcpStream::connect((THERE, first.port())).unwrap();
                assert_eq!(guest.accept(place).1, stream.local_addr().unwrap());
            };
            reached();
            // Its answer is one too many when it comes, and so is that it ended.
            silent.answers(gone);
            assert_eq!(guest.wanted(), []);
            reached();
            let asks = other("127.0.0.9", 0);
            asks.send_to(b"there", (THERE, second.port())).unwrap();
            assert_eq!(guest.next(link).0, b"there");
        }

        #[test]
        fn nfr5_nothing_is_left_of_a_socket_closed_while_its_process_does_not_answer() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_one, first) = at_localhost();
            let (_two, second) = datagrams_at_localhost();
            let numbers = [guest.listen(first), guest.datagrams(second).unwrap()];
            let silent = Silent::default();
            host_is_at(&[HERE, THERE]);
            assert_eq!(guest.networks_changed(), numbers);
            for number in numbers {
                (guest.links)
                    .adopt(number, 2, |_| Ok(silent.later()))
                    .unwrap();
                guest.links.close(number);
            }
            // The answer comes to nobody, and the kernel is asked for nobody.
            silent.answers(|| Ok(socket(false, false)));
            assert_eq!(guest.networks_changed(), []);
            drop(TcpListener::bind((THERE, first.port())).unwrap());
            drop(UdpSocket::bind((THERE, second.port())).unwrap());
        }

        /// The process that opened the socket has ended, and another has the socket.
        #[test]
        fn fr28_a_socket_whose_opener_has_ended_gets_the_addresses_that_come_later() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_one, every) = datagrams_at_localhost();
            let link = guest.datagrams(every).unwrap();
            guest.hears_nothing(link);
            let asks = other("127.0.0.9", 0);
            host_is_at(&[HERE, THERE]);
            assert_eq!(guest.networks_changed(), [link]);
            let ended = guest
                .links
                .adopt(link, 2, |_| Ok(Arc::new(|_, done| done(gone()))));
            assert!(ended.is_ok());
            assert_eq!(guest.wanted(), [link]);
            guest.links.adopt(link, 2, |it| Ok(later(it))).unwrap();
            asks.send_to(b"there", (THERE, every.port())).unwrap();
            assert_eq!(guest.next(link).0, b"there");

            // When the kernel found nobody, whoever asks for what came has it look again.
            host_is_at(&[THERE]);
            guest.changed();
            host_is_at(&[HERE, THERE]);
            assert_eq!(guest.networks_changed(), [link]);
            guest.hears_nothing(link);
            assert_eq!(guest.wanted(), [link]);
        }

        /// Windows refuses a port at every address of IPv4 only to the second that asks for just that. A
        /// program that has it for both kinds, as many servers do, shows only to one that asks for both,
        /// so a guest's socket for IPv4 takes one of IPv6 for that question.
        #[cfg(windows)]
        #[test]
        fn fr28_windows_shows_a_program_of_both_kinds_only_to_who_asks_for_both() {
            use windows_sys::Win32::Networking::WinSock as winsock;
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            for datagrams in [false, true] {
                // As a program of the host has it that says nothing of being alone.
                let host = socket(true, datagrams);
                // SAFETY: made just now, and nobody else's. Either kind says where it is.
                let host = unsafe {
                    use std::os::windows::io::FromRawSocket;
                    UdpSocket::from_raw_socket(host as _)
                };
                // SAFETY: zeros are any address of IPv6 and any port, once the family is said.
                let mut any: winsock::SOCKADDR_IN6 = unsafe { std::mem::zeroed() };
                any.sin6_family = winsock::AF_INET6;
                let both = 0u32;
                // SAFETY: a socket of this function's, and values as long as is said.
                let had = unsafe {
                    use std::os::windows::io::AsRawSocket;
                    let number = host.as_raw_socket() as winsock::SOCKET;
                    winsock::setsockopt(
                        number,
                        winsock::IPPROTO_IPV6,
                        winsock::IPV6_V6ONLY,
                        (&raw const both).cast(),
                        size_of_val(&both) as i32,
                    ) == 0
                        && winsock::bind(number, (&raw const any).cast(), size_of_val(&any) as i32)
                            == 0
                };
                assert!(had, "{}", io::Error::last_os_error());
                let every = SocketAddr::from(([0; 4], host.local_addr().unwrap().port()));
                match datagrams {
                    true => drop(UdpSocket::bind(every).expect("it shows to IPv4 as well")),
                    false => drop(TcpListener::bind(every).expect("it shows to IPv4 as well")),
                }
                let how = How {
                    datagrams,
                    shared: false,
                    one_of_all: false,
                };
                let asks = socket(true, datagrams);
                let asked = sockets::nobody_has(asks, every.port(), Every::Both, how);
                assert_eq!(asked, Err(IN_USE));
                let guests = match datagrams {
                    true => guest.datagrams(every),
                    false => guest.bind(every),
                };
                assert_eq!(guests, Err(IN_USE), "for datagrams: {datagrams}");
            }
        }

        /// The sockets that a guest process made for a call, which asks for none at once: those for
        /// IPv4, and those for IPv6.
        struct Stock {
            datagrams: bool,
            made: RefCell<[Vec<usize>; 2]>,
            asked: RefCell<Vec<bool>>,
        }

        impl Stock {
            fn new(datagrams: bool) -> Self {
                Self {
                    datagrams,
                    made: RefCell::default(),
                    asked: RefCell::default(),
                }
            }

            fn one(&self, ipv6: bool) -> io::Result<usize> {
                self.asked.borrow_mut().push(ipv6);
                let next = self.made.borrow_mut()[usize::from(ipv6)].pop();
                next.ok_or(io::ErrorKind::WouldBlock.into())
            }

            /// Makes `call`, one for IPv4, until it has what it takes, as the kernel does: each time the
            /// process has made as many as the call asked for, and `between` is what is so meanwhile.
            fn until_there<T>(
                &self,
                call: impl Fn(&Now) -> Result<T, i32>,
                between: impl Fn(),
            ) -> Result<T, i32> {
                for _ in 0..6 {
                    let done = call(&|ipv6| self.one(ipv6));
                    // Only Windows is asked with one of IPv6, and once, whether another has the port.
                    let ipv6 = self.asked.borrow().iter().filter(|&&ipv6| ipv6).count();
                    assert!(ipv6 <= usize::from(cfg!(windows)), "{ipv6} of IPv6");
                    if !matches!(done, Err(WANTED)) {
                        return done;
                    }
                    between();
                    let asked = std::mem::take(&mut *self.asked.borrow_mut());
                    let mut made = self.made.borrow_mut();
                    for ipv6 in [false, true] {
                        let made = &mut made[usize::from(ipv6)];
                        for _ in made.len()..asked.iter().filter(|&&it| it == ipv6).count() {
                            made.push(socket(ipv6, self.datagrams));
                        }
                    }
                }
                panic!("it asks for more each time");
            }

            /// As [`make`], of these.
            fn make<'a>(&self, now: &'a Now<'a>) -> Option<Make<'a>> {
                Some(Make {
                    now: Box::new(now),
                    later: later(self.datagrams),
                })
            }
        }

        #[test]
        fn nfr5_a_call_that_lacks_sockets_keeps_nothing_and_is_made_again() {
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            let (_one, every) = datagrams_at_localhost();
            let exact = Wanted {
                exact: true,
                ..Wanted::default()
            };
            let stock = Stock::new(true);
            let open = |now: &Now| {
                let first = next_of(now, false)?.give();
                (guest.links).datagrams_with(first, every, exact, || stock.make(now))
            };
            // Nobody has the port while the process makes them.
            let free = || drop(other(HERE, every.port()));
            let link = stock.until_there(open, free).unwrap();
            assert!(UdpSocket::bind((HERE, every.port())).is_err());
            // One that sends has the address that came first, and sends once. That is the only address
            // here: a host sends to any of its own localhost from the one of them it is at, so another
            // that stands for a network's would do as well.
            host_is_at(&["127.0.0.4"]);
            assert_eq!(guest.networks_changed(), [link]);
            let asks = other("127.0.0.4", 0);
            let to = asks.local_addr().ok();
            let send = |now: &Now| guest.links.send_with(link, to, b"me", Some(now));
            stock.until_there(send, || ()).unwrap();
            let from = SocketAddr::new("127.0.0.4".parse().unwrap(), every.port());
            assert_eq!(asks.recv_from(&mut [0; 100]).unwrap(), (2, from));
            asks.set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            assert!(asks.recv_from(&mut [0; 100]).is_err());
            // And so has one that is for one other side no more.
            guest.links.peer(link, to).unwrap();
            host_is_at(&[THERE, "127.0.0.4"]);
            let not = |now: &Now| guest.links.peer_with(link, None, Some(now));
            stock.until_there(not, || ()).unwrap();
            asks.send_to(b"there", (THERE, every.port())).unwrap();
            assert_eq!(guest.next(link).0, b"there");
        }

        /// A port that nobody has at any address, for datagrams or for connections, and that the host gives
        /// to no other test or program that asks for any port: Linux gives those one from 32768 on, Windows
        /// from 49152 on. A port that the host chose would be free for the kind it was asked for alone, and
        /// somebody else's as soon as it is let go of. The tests of `datagrams` have those below 26000.
        fn nobodys() -> u16 {
            let taken = |port, datagrams| {
                let how = How {
                    datagrams,
                    ..How::default()
                };
                let both = socket(true, datagrams);
                sockets::is_taken(Every::Ipv4.at(port), how)
                    || sockets::nobody_has(both, port, Every::Both, how).is_err()
            };
            (26_000..32_768)
                .find(|&port| !taken(port, true) && !taken(port, false))
                .expect("the host has a port that nobody has")
        }

        /// A socket for every address of IPv4 takes one more on Windows, to ask who has both kinds.
        #[test]
        fn nfr5_a_port_that_nobody_has_takes_no_socket_more_than_the_question() {
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            let free = nobodys();
            let exact = Wanted {
                exact: true,
                ..Wanted::default()
            };
            let question: &[bool] = if cfg!(windows) { &[true] } else { &[] };
            for (ip, port, more) in [
                ("0.0.0.0", free, question),
                // One that the host chooses is nobody's, and one address is asked for as it is.
                ("0.0.0.0", 0, &[]),
                (HERE, free, &[]),
            ] {
                let at = SocketAddr::new(ip.parse().unwrap(), port);
                let asked = [&[false], more].concat();
                let stock = Stock::new(true);
                let open = |now: &Now| {
                    let first = next_of(now, false)?.give();
                    (guest.links).datagrams_with(first, at, exact, || stock.make(now))
                };
                let link = stock.until_there(open, || ()).unwrap();
                assert_eq!(*stock.asked.borrow(), asked, "for datagrams at {at}");
                guest.links.close(link);
                let stock = Stock::new(false);
                let bind = |now: &Now| {
                    let first = next_of(now, false)?.give();
                    (guest.links).bind_with(first, at, false, || stock.make(now))
                };
                let place = stock.until_there(bind, || ()).unwrap();
                assert_eq!(*stock.asked.borrow(), asked, "for connections at {at}");
                guest.links.close(place);
            }
        }

        #[test]
        fn nfr5_who_came_stays_while_a_call_lacks_sockets() {
            host_is_at(&[HERE, THERE]);
            let guest = Guest::new();
            let (_host, every) = at_localhost();
            let stock = Stock::new(false);
            let bind = |now: &Now| {
                let first = next_of(now, false)?.give();
                (guest.links).bind_with(first, every, false, || stock.make(now))
            };
            let place = stock.until_there(bind, || ()).unwrap();
            let listen = |now: &Now| guest.links.listen_with(place, None, 8, Some(now));
            stock.until_there(listen, || ()).unwrap();
            for ip in [HERE, THERE, HERE] {
                let stream = TcpStream::connect((ip, every.port())).unwrap();
                guest.came(place);
                let accept = |now: &Now| guest.links.accept_with(place, None, Some(now));
                let there = || assert_ne!(guest.links.state(place) & BYTES, 0);
                let (link, whose) = stock.until_there(accept, there).unwrap();
                assert_eq!(whose, stream.local_addr().unwrap());
                guest.links.close(link);
            }
        }

        #[test]
        fn fr28_who_sends_has_the_address_that_came_just_before() {
            host_is_at(&[HERE]);
            let guest = Guest::new();
            let (_one, every) = datagrams_at_localhost();
            let link = guest.datagrams(every).unwrap();
            host_is_at(&[THERE]);
            let silent = Silent::default();
            assert_eq!(guest.networks_changed(), [link]);
            (guest.links)
                .adopt(link, 2, |_| Ok(silent.later()))
                .unwrap();
            // Its thread makes the socket in the call, and what was asked for before is one too many.
            let asks = other("127.0.0.9", 0);
            let now = |ipv6| Ok(socket(ipv6, true));
            let to = asks.local_addr().ok();
            guest.links.send_with(link, to, b"me", Some(&now)).unwrap();
            let there = SocketAddr::new(THERE.parse().unwrap(), every.port());
            assert_eq!(asks.recv_from(&mut [0; 100]).unwrap(), (2, there));
            silent.answers(|| Ok(socket(false, true)));
            guest.hears_nothing(link);
            asks.send_to(b"there", there).unwrap();
            assert_eq!(guest.next(link).0, b"there");
        }
    }
}
