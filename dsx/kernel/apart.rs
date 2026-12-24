//! A port that the guest has at every address, while a program of the host has it at localhost.
//!
//! The guest's network is not the host's localhost, so the guest gets the port all the same, and
//! every host answers alike:
//!
//! - One socket for every address is asked for first, and is all there is when the host gives it.
//! - After a refusal the port is asked for at each address of the computer's by itself. One that is
//!   refused at an address of a network is a refusal for the guest (`EADDRINUSE`), and so is
//!   another program that has every address, whether or not the host lets the two be side by side.
//!   At localhost a refusal is none: that address stays the host's program's.
//! - The guest sees one socket still: [`crate::listens`] and [`crate::datagrams`] put what comes to
//!   the sockets into one queue.
//! - When the host tells of a change of its networks, a socket is made for each address that came,
//!   and that of one that went is let go of. A port that a program of the host has at the new
//!   address by then stays that program's, as the guest was told long ago that it has the port. The
//!   other addresses go on, and that one is asked for again at the next change.
//! - It stays so until the guest closes its socket.
//!
//! What a socket is asked for with, and how it shows that another has every address, is each
//! host's (`own` and `nobody_has_all` of `sockets.mingw.rs` and `sockets.posix.rs`).

use crate::links::sockets;
use crate::networks::Network;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard};

/// Makes a socket of the guest's process, for IPv6 or for IPv4, on any thread and at any time. It is
/// the caller's to close.
pub type Make = Arc<dyn Fn(bool) -> io::Result<usize> + Send + Sync>;

/// The kernel's error number for a port that another has (`EADDRINUSE`).
pub(crate) const IN_USE: i32 = 98;
/// The kernel's error number for an address that is not this computer's (`EADDRNOTAVAIL`).
pub(crate) const NO_ADDRESS: i32 = 99;
/// The kernel's error number for a process that gives no socket (`EACCES`).
pub(crate) const NO_SOCKET: i32 = 13;

pub(crate) fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

/// What a socket is asked for its address with.
#[derive(Clone, Copy, Default)]
pub(crate) struct How {
    /// For UDP, not for TCP.
    #[cfg_attr(
        not(unix),
        allow(dead_code, reason = "Windows has the same rules for both")
    )]
    pub(crate) datagrams: bool,
    /// Others may have the same address when they want it so too.
    pub(crate) shared: bool,
    /// Whoever asks looks itself whether another has every address ([`sockets::nobody_has_all`]).
    #[cfg_attr(
        not(target_os = "macos"),
        allow(dead_code, reason = "the others say so without being asked")
    )]
    pub(crate) one_of_all: bool,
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

    /// Has a socket at each of `wanted`, which `have` makes, and none anywhere else. With `first`
    /// the guest waits for the answer: a refusal at an address of a network is the guest's.
    /// Otherwise the others go on without that one. Whether one is missing for another reason than
    /// another program that has it, so that it may be had before the networks change again.
    pub(crate) fn follow(
        &mut self,
        wanted: &[At],
        first: bool,
        mut have: impl FnMut(&At) -> Result<T, i32>,
        let_go: impl FnMut(T),
    ) -> Result<bool, i32> {
        self.keep(|at, _| wanted.contains(at), let_go);
        let mut missing = false;
        for at in wanted {
            if self.0.iter().any(|it| it.0 == *at) {
                continue;
            }
            match have(at) {
                Ok(it) => self.0.push((*at, it)),
                // The computer has just left that network, or is not on it yet: it tells of that.
                Err(NO_ADDRESS) => {}
                Err(error) if first && at.need == Need::Network => return Err(error),
                Err(IN_USE) => {}
                Err(_) => missing = true,
            }
        }
        Ok(missing)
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

/// Whoever has sockets at each address, and is told when the host's networks changed.
pub(crate) trait Follower: Send + Sync {
    fn networks_changed(&self);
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

    /// The host is on networks where it has these addresses, one each, to this thread.
    #[cfg(any(windows, target_os = "linux"))]
    fn host_is_at(addresses: &[&str]) {
        let networks = (addresses.iter().enumerate())
            .map(|(number, it)| network(it, number as u32 + 1))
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
    fn parts(every: &str, networks: &[Network]) -> Parts<usize> {
        let mut parts = Parts::default();
        let mut number = 0;
        let have = |_: &At| {
            number += 1;
            Ok(number)
        };
        parts
            .follow(&addresses(at(every), false, networks), true, have, |_| {
                panic!("none was there")
            })
            .unwrap();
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
        let wanted = addresses(at("0.0.0.0:80"), false, &networks);
        let refused_at = |refused: &'static str, first| {
            let mut parts = Parts::default();
            let have = |it: &At| match it.at.ip().to_string() == refused {
                true => Err(IN_USE),
                false => Ok(it.at.ip().to_string()),
            };
            let followed = parts.follow(&wanted, first, have, |_| {});
            (
                followed,
                parts.iter().map(|it| it.1.clone()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(refused_at("198.51.100.7", true).0, Err(IN_USE));
        assert_eq!(
            refused_at("127.0.0.1", true),
            (
                Ok(false),
                vec!["192.0.2.7".to_owned(), "198.51.100.7".to_owned()]
            )
        );
        // Later the others go on.
        assert_eq!(
            refused_at("198.51.100.7", false),
            (
                Ok(false),
                vec!["192.0.2.7".to_owned(), "127.0.0.1".to_owned()]
            )
        );
    }

    #[test]
    fn fr28_the_sockets_follow_the_addresses_and_the_others_stay() {
        let mut parts = parts("0.0.0.0:80", &[network("192.0.2.7", 1)]);
        let wanted = addresses(at("0.0.0.0:80"), false, &[network("198.51.100.7", 2)]);
        let mut gone = Vec::new();
        let followed = parts.follow(&wanted, false, |_| Ok(9), |it| gone.push(it));
        assert_eq!((followed, gone), (Ok(false), vec![1]));
        let now: Vec<_> = parts.iter().map(|it| (it.0.at, it.1)).collect();
        assert_eq!(now, [(at("127.0.0.1:80"), 2), (at("198.51.100.7:80"), 9)]);
        // What is no refusal is asked for again before the networks change.
        let failed = parts.follow(
            &addresses(at("0.0.0.0:80"), false, &[network("192.0.2.7", 1)]),
            false,
            |_| Err(NO_SOCKET),
            |_| {},
        );
        assert_eq!(failed, Ok(true));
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
        use std::time::Duration;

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

        fn make(datagrams: bool) -> Option<Make> {
            Some(Arc::new(move |ipv6| Ok(socket(ipv6, datagrams))))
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

            fn bind(&self, at: SocketAddr) -> Result<u64, i32> {
                let first = socket(at.is_ipv6(), false);
                self.links.bind_with(first, at, false, || make(false))
            }

            fn listen(&self, at: SocketAddr) -> u64 {
                let place = self.bind(at).unwrap();
                self.links.listen(place, None, 8).unwrap();
                place
            }

            /// Waits until somebody came to `place`.
            fn came(&self, place: u64) {
                while self.links.state(place) & BYTES == 0 {
                    self.told();
                }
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
                loop {
                    match self.links.receive(link, &mut room) {
                        Ok((count, from)) => return (room[..count].to_vec(), from),
                        Err(error) => assert_eq!(error, AGAIN),
                    }
                    self.told();
                }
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
            let changed = || crate::start::asks_for_networks(&guest.links);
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
            let changed = || crate::start::asks_for_networks(&guest.links);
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
    }
}
