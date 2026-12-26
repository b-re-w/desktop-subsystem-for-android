//! A port of the guest's at every address of the computer's, beside programs of a Linux or macOS
//! host, and what the host itself says of such ports. `sockets.rs` has the same for Windows, and
//! `lan.rs` has addresses that come and go.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use dsx_kernel::apart::{Done, Make};
use dsx_kernel::datagrams::{Wanted, AGAIN};
use dsx_kernel::links::{Links, BYTES};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_secs(10);
/// The kernel's error number for a port that another has (`EADDRINUSE`).
const IN_USE: i32 = 98;
const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const EVERY: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

/// The address the computer reaches others from; choosing it sends nothing.
fn own_address() -> IpAddr {
    let from = UdpSocket::bind((EVERY, 0)).unwrap();
    (from.connect("192.0.2.1:9")).expect("the computer has a network");
    let own = from.local_addr().unwrap().ip();
    assert!(!own.is_loopback() && !own.is_unspecified());
    own
}

/// A socket as a guest process makes one.
fn socket(ipv6: bool, datagrams: bool) -> usize {
    let family = if ipv6 { libc::AF_INET6 } else { libc::AF_INET };
    let kind = if datagrams {
        libc::SOCK_DGRAM
    } else {
        libc::SOCK_STREAM
    };
    // SAFETY: the call takes values only.
    let socket = unsafe { libc::socket(family, kind, 0) };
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

fn every(ipv6: bool, port: u16) -> SocketAddr {
    if ipv6 {
        (Ipv6Addr::UNSPECIFIED, port).into()
    } else {
        (Ipv4Addr::UNSPECIFIED, port).into()
    }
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

    fn accept(&self, place: u64) -> (u64, SocketAddr) {
        self.until("a connection", || {
            (self.links.state(place) & BYTES != 0).then_some(())
        });
        self.links.accept(place, None).unwrap()
    }

    fn datagrams(&self, at: SocketAddr, shared: bool) -> Result<u64, i32> {
        let wanted = Wanted {
            exact: true,
            shared,
            ..Wanted::default()
        };
        let first = socket(at.is_ipv6(), true);
        (self.links).datagrams_with(first, at, wanted, || make(true))
    }

    fn next(&self, link: u64) -> Vec<u8> {
        let mut room = [0; 100];
        self.until("a datagram", || match self.links.receive(link, &mut room) {
            Ok((count, _)) => Some(room[..count].to_vec()),
            Err(error) => {
                assert_eq!(error, AGAIN);
                None
            }
        })
    }
}

#[test]
fn fr28_a_port_the_host_has_at_localhost_alone_is_the_guests_everywhere_else() {
    let own = own_address();
    let guest = Guest::new();
    for ipv6 in [false, true] {
        let host = TcpListener::bind((LOCALHOST, 0)).unwrap();
        let port = host.local_addr().unwrap().port();
        let place = guest.bind(every(ipv6, port)).unwrap();
        guest.links.listen(place, None, 8).unwrap();
        assert_eq!(guest.links.here(place), Some(every(ipv6, port)));
        let other = TcpStream::connect((own, port)).unwrap();
        let (link, whose) = guest.accept(place);
        assert_eq!(whose, other.local_addr().unwrap());
        let local = TcpStream::connect((LOCALHOST, port)).unwrap();
        assert_eq!(host.accept().unwrap().1, local.local_addr().unwrap());
        guest.links.close(link);
        guest.links.close(place);
    }
}

#[test]
fn fr28_a_port_the_host_has_at_its_network_or_everywhere_is_not_the_guests() {
    let guest = Guest::new();
    for ip in [own_address(), EVERY] {
        let host = TcpListener::bind((ip, 0)).unwrap();
        let port = host.local_addr().unwrap().port();
        for ipv6 in [false, true] {
            let bound = guest.bind(every(ipv6, port));
            assert_eq!(bound, Err(IN_USE), "IPv6: {ipv6}, beside a program at {ip}");
        }
        let bound = guest.bind((own_address(), port).into());
        assert_eq!(bound, Err(IN_USE), "one address, beside a program at {ip}");
        let host = UdpSocket::bind((ip, 0)).unwrap();
        let port = host.local_addr().unwrap().port();
        for ipv6 in [false, true] {
            let bound = guest.datagrams(every(ipv6, port), false);
            assert_eq!(bound, Err(IN_USE), "IPv6: {ipv6}, beside a program at {ip}");
        }
    }
}

/// Who comes to it over IPv4 is not promised to a server for IPv6 alone.
#[test]
fn fr28_a_port_the_host_has_everywhere_over_ipv4_is_the_guests_for_ipv6_alone() {
    let guest = Guest::new();
    let host = TcpListener::bind((EVERY, 0)).unwrap();
    let at = every(true, host.local_addr().unwrap().port());
    let first = socket(true, false);
    let bound = (guest.links).bind_with(first, at, true, || make(false));
    assert_eq!(guest.links.here(bound.unwrap()), Some(at));
    let host = UdpSocket::bind((EVERY, 0)).unwrap();
    let at = every(true, host.local_addr().unwrap().port());
    let wanted = Wanted {
        exact: true,
        ipv6_alone: true,
        ..Wanted::default()
    };
    let first = socket(true, true);
    let bound = (guest.links).datagrams_with(first, at, wanted, || make(true));
    assert!(bound.is_ok(), "{bound:?}");
}

/// As when a server is started again: its connections still end.
#[test]
fn fr28_a_port_is_had_again_while_its_connections_last() {
    let own = own_address();
    for (at, reached) in [
        (every(false, 0), &[own, LOCALHOST][..]),
        ((own, 0).into(), &[own]),
    ] {
        started_again(at, reached);
    }
    // Another program's is another's still.
    let host = TcpListener::bind((own, 0)).unwrap();
    let taken = every(false, host.local_addr().unwrap().port());
    assert_eq!(Guest::new().bind(taken), Err(IN_USE));
}

fn started_again(mut at: SocketAddr, reached: &[IpAddr]) {
    let guest = Guest::new();
    let mut connections = Vec::new();
    for _ in 0..3 {
        let place = guest.bind(at).unwrap();
        at = guest.links.here(place).unwrap();
        guest.links.listen(place, None, 8).unwrap();
        for ip in reached {
            let other = TcpStream::connect((*ip, at.port())).unwrap();
            connections.push((guest.accept(place).0, other));
        }
        guest.links.close(place);
    }
    for (link, _other) in connections {
        guest.links.close(link);
    }
}

#[test]
fn fr28_datagrams_to_a_port_the_host_has_at_localhost_are_the_guests_everywhere_else() {
    let own = own_address();
    let guest = Guest::new();
    for (ipv6, shared) in [(false, false), (true, false), (false, true)] {
        let host = UdpSocket::bind((LOCALHOST, 0)).unwrap();
        host.set_read_timeout(Some(SOON)).unwrap();
        let port = host.local_addr().unwrap().port();
        let link = guest.datagrams(every(ipv6, port), shared).unwrap();
        let asks = UdpSocket::bind((own, 0)).unwrap();
        asks.set_read_timeout(Some(SOON)).unwrap();
        asks.send_to(b"who?", (own, port)).unwrap();
        assert_eq!(guest.next(link), b"who?");
        let asker = asks.local_addr().unwrap();
        guest.links.send(link, Some(asker), b"me").unwrap();
        let (count, from) = asks.recv_from(&mut [0; 100]).unwrap();
        assert_eq!((count, from), (2, (own, port).into()));
        let local = UdpSocket::bind((LOCALHOST, 0)).unwrap();
        local.send_to(b"host", (LOCALHOST, port)).unwrap();
        assert_eq!(host.recv_from(&mut [0; 100]).unwrap().0, 4);
        guest.links.close(link);
    }
}

/// What is sent to everybody on the network is heard once.
///
/// macOS lets a program send to the local network when its user allowed it, when a terminal
/// started it or when it runs as the administrator. A CI runner's programs are none of these, so
/// CI runs this one there with sudo.
#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "needs macOS's permission for the local network, which CI has with sudo"
)]
fn fr28_datagrams_to_everybody_are_heard_beside_a_program_at_localhost() {
    let own = own_address();
    let guest = Guest::new();
    for (ipv6, shared) in [(false, false), (true, false), (false, true)] {
        let host = UdpSocket::bind((LOCALHOST, 0)).unwrap();
        let port = host.local_addr().unwrap().port();
        let link = guest.datagrams(every(ipv6, port), shared).unwrap();
        let asks = UdpSocket::bind((own, 0)).unwrap();
        asks.set_broadcast(true).unwrap();
        asks.send_to(b"all", (Ipv4Addr::BROADCAST, port)).unwrap();
        asks.send_to(b"one", (own, port)).unwrap();
        let mut heard = [guest.next(link), guest.next(link)];
        heard.sort();
        assert_eq!(heard, [b"all".to_vec(), b"one".to_vec()]);
        guest.links.close(link);
    }
}

/// What macOS says of ports, which the guest's sockets are asked for by.
#[cfg(target_os = "macos")]
mod of_macos {
    use super::*;
    use std::io::ErrorKind;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    /// Has a new socket be at `at`, beside others when it wants it so.
    fn have(datagrams: bool, at: SocketAddr, beside: bool) -> Result<OwnedFd, ErrorKind> {
        let SocketAddr::V4(at) = at else {
            panic!("only of IPv4 here");
        };
        // SAFETY: made just now, and nobody else's.
        let socket = unsafe { OwnedFd::from_raw_fd(socket(false, datagrams) as i32) };
        let on = libc::c_int::from(beside);
        // SAFETY: zeros are an address of no kind, which is filled in.
        let mut address: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        address.sin_len = size_of_val(&address) as u8;
        address.sin_family = libc::AF_INET as libc::sa_family_t;
        address.sin_port = at.port().to_be();
        address.sin_addr.s_addr = u32::from_ne_bytes(at.ip().octets());
        // SAFETY: a word and an address of this function's, each as long as is said.
        let bound = unsafe {
            let fd = socket.as_raw_fd();
            let level = libc::SOL_SOCKET;
            libc::setsockopt(fd, level, libc::SO_REUSEADDR, (&raw const on).cast(), 4);
            let length = size_of_val(&address) as libc::socklen_t;
            libc::bind(fd, (&raw const address).cast(), length)
        };
        match bound {
            0 => Ok(socket),
            _ => Err(std::io::Error::last_os_error().kind()),
        }
    }

    /// Whether a port is given at every address and at the network's, alone and beside others.
    fn given(datagrams: bool, port: u16) -> [bool; 4] {
        let own = own_address();
        [(EVERY, false), (own, false), (EVERY, true), (own, true)].map(|(ip, beside)| {
            match have(datagrams, (ip, port).into(), beside) {
                Ok(_) => true,
                Err(ErrorKind::AddrInUse) => false,
                Err(error) => panic!("{ip}, beside others: {beside}: {error}"),
            }
        })
    }

    #[test]
    fn fr28_macos_says_who_has_a_port_the_way_the_guests_sockets_ask() {
        let own = own_address();
        for datagrams in [false, true] {
            let at = |ip: IpAddr| {
                let held = have(datagrams, (ip, 0).into(), false).unwrap();
                let port = if datagrams {
                    let socket = UdpSocket::from(held.try_clone().unwrap());
                    socket.local_addr().unwrap().port()
                } else {
                    let socket = TcpListener::from(held.try_clone().unwrap());
                    socket.local_addr().unwrap().port()
                };
                (held, port)
            };
            let (_held, port) = at(LOCALHOST);
            let localhost = given(datagrams, port);
            let (_held, port) = at(own);
            let network = given(datagrams, port);
            let (_held, port) = at(EVERY);
            let everywhere = given(datagrams, port);
            println!("datagrams: {datagrams}, a program at localhost: {localhost:?}, at the network: {network:?}, everywhere: {everywhere:?}");
            // One at localhost is in the way of none but who asks for every address alone, and is
            // passed over by who asks beside others.
            assert_eq!(localhost, [false, true, true, true]);
            // Who asks for that very address is refused, however it asks.
            assert_eq!(network, [false, false, true, false]);
            // Who asks for one address beside others is not told of one who has all.
            assert_eq!(everywhere, [false, false, false, true]);
        }
    }

    /// So one for IPv4 has to ask, and may have the port meanwhile.
    #[test]
    fn fr28_macos_gives_one_for_both_kinds_a_port_that_ipv4_has_everywhere() {
        let both = Ipv6Addr::UNSPECIFIED;
        let ipv4 = UdpSocket::from(have(true, (EVERY, 0).into(), false).unwrap());
        let port = ipv4.local_addr().unwrap().port();
        let _both = UdpSocket::bind((both, port)).expect("datagrams beside IPv4's");
        drop(ipv4);
        assert!(!given(true, port)[0], "beside one for both kinds");
        let ipv4 = TcpListener::from(have(false, (EVERY, 0).into(), false).unwrap());
        let port = ipv4.local_addr().unwrap().port();
        let _both = TcpListener::bind((both, port)).expect("connections beside IPv4's");
        drop(ipv4);
        assert!(!given(false, port)[0], "beside one for both kinds");
    }

    #[test]
    fn fr28_macos_gives_a_port_whose_connections_last_only_beside_others() {
        let own = own_address();
        let listener = TcpListener::from(have(false, (own, 0).into(), false).unwrap());
        let port = listener.local_addr().unwrap().port();
        // SAFETY: the socket is open.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 8) }, 0);
        let other = TcpStream::connect((own, port)).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        drop(listener);
        assert_eq!(given(false, port), [false, false, true, true], "open");
        drop(accepted);
        drop(other);
        assert_eq!(given(false, port), [false, false, true, true], "ending");
    }
}
