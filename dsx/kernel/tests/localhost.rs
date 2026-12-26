//! Which of the guest's servers the host's programs reach at localhost, and what becomes of them when
//! the rule changes while they listen. `reach_handed.rs` of `dsx-process` has the way that Windows
//! needs for it out of a container.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_kernel::apart::{Done, Make};
use dsx_kernel::datagrams::{Wanted, AGAIN};
use dsx_kernel::links::{Links, BYTES};
use dsx_kernel::listens::{AtLocalhost, Listening, Program, Told};
use dsx_kernel::localhost::{Every, Localhost, Nothing, Owner, Protocol, Rule, Rules};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::ops::Range;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(10);
const IPV4: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const IPV6: IpAddr = IpAddr::V6(Ipv6Addr::LOCALHOST);
const EVERY_IPV4: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
const EVERY: IpAddr = IpAddr::V6(Ipv6Addr::UNSPECIFIED);

#[cfg(windows)]
mod host {
    use dsx_kernel::localhost::Way;
    use std::net::{SocketAddr, TcpListener, UdpSocket};
    use std::os::windows::io::IntoRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        WSASocketW, AF_INET, AF_INET6, INVALID_SOCKET, SOCK_DGRAM, SOCK_STREAM,
        WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
    };

    /// A socket as a guest process makes one.
    pub fn socket(ipv6: bool, datagrams: bool) -> usize {
        let family = if ipv6 { AF_INET6 } else { AF_INET };
        let kind = if datagrams { SOCK_DGRAM } else { SOCK_STREAM };
        let flags = WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT;
        let none = std::ptr::null();
        // SAFETY: the call takes values only.
        let socket = unsafe { WSASocketW(family.into(), kind, 0, none, 0, flags) };
        assert_ne!(socket, INVALID_SOCKET);
        socket
    }

    /// As the program outside the container, in this process.
    pub struct Own;

    impl dsx_kernel::localhost::Opens for Own {
        fn open(&self, at: SocketAddr, _: bool) -> Result<usize, i32> {
            let listener = TcpListener::bind(at).map_err(|_| 98)?;
            Ok(listener.into_raw_socket() as usize)
        }

        fn open_datagrams(&self, at: SocketAddr, _: bool, _: bool) -> Result<Way, i32> {
            let socket = UdpSocket::bind(at).map_err(|_| 98)?;
            Ok(Way::Socket(socket.into_raw_socket() as usize))
        }
    }
}
#[cfg(unix)]
mod host {
    pub use dsx_kernel::localhost::Own;

    /// A socket as a guest process makes one.
    pub fn socket(ipv6: bool, datagrams: bool) -> usize {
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
}

fn make() -> Option<Make<'static>> {
    makes(false)
}

fn makes(datagrams: bool) -> Option<Make<'static>> {
    let made = move |ipv6| Ok(host::socket(ipv6, datagrams));
    Some(Make {
        now: Box::new(made),
        later: Arc::new(move |ipv6, done: Done| done(made(ipv6))),
    })
}

/// The address the computer reaches others from; choosing it sends nothing.
fn own_address() -> IpAddr {
    let from = UdpSocket::bind((EVERY_IPV4, 0)).unwrap();
    (from.connect("192.0.2.1:9")).expect("the computer has a network");
    from.local_addr().unwrap().ip()
}

/// A port that nobody has, for connections or for datagrams, and that no other test of this program
/// is given: they run beside each other. The host gives the ones it chooses itself, for sockets that
/// ask for any, from 32768 on, so none of those gets this one meanwhile.
fn free() -> u16 {
    static PORTS: Mutex<Range<u16>> = Mutex::new(20011..32768);
    let nobody_has = |port: &u16| {
        [EVERY_IPV4, IPV4, EVERY, IPV6].into_iter().all(|ip| {
            TcpListener::bind((ip, *port)).is_ok() && UdpSocket::bind((ip, *port)).is_ok()
        })
    };
    let port = PORTS.lock().unwrap().find(nobody_has);
    port.expect("nobody has one of the ports")
}

/// As a program that chose its port wants it.
const SERVES: Wanted = Wanted {
    exact: true,
    shared: false,
    ipv6_alone: false,
    serves: true,
};

/// The user's rule: the port of the host's for each of the guest's users.
struct To(Vec<(u32, u16)>);

impl Rule for To {
    fn port(&self, owner: &Owner, _: Protocol, _: SocketAddr) -> Option<u16> {
        let mine = (self.0.iter()).find(|it| (it.0, "ubuntu") == (owner.user, &*owner.group));
        mine.map(|it| it.1)
    }
}

struct Guest {
    links: Links,
    raised: Receiver<()>,
    rules: Rules,
    told: Receiver<Vec<Listening>>,
}

impl Guest {
    fn new(rule: impl Rule + 'static) -> Self {
        // It has this process ready for sockets.
        free();
        let (raise, raised) = channel();
        let raise = Mutex::new(raise);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        });
        let (tell, told) = channel();
        let tell = Mutex::new(tell);
        let rules = Rules::new(Arc::new(rule));
        let links = links
            .with_listening(Told::new(move |all| {
                let _ = tell.lock().unwrap().send(all);
            }))
            .with_localhost(Some(Localhost::new(rules.clone(), Arc::new(host::Own))));
        Self {
            links,
            raised,
            rules,
            told,
        }
    }

    /// A server of `user`'s at `ip`, as the kernel has it listen.
    fn listens(&self, user: u32, ip: IpAddr, port: u16) -> u64 {
        let at = (ip, port).into();
        let bound = self.links.bind_ruled(at, false, make);
        let place = bound.expect("the rule says of it").unwrap();
        self.links.listens_for(place, user);
        self.links.listens_as(place, "ubuntu", "server");
        self.links.listen(place, None, 8).unwrap();
        place
    }

    /// A server of `user`'s that takes datagrams at `ip`, as the kernel has it.
    fn serves(&self, user: u32, ip: IpAddr, port: u16) -> u64 {
        let opened = (self.links).datagrams_ruled((ip, port).into(), SERVES, || makes(true));
        let link = opened.expect("the rule says of it").unwrap();
        self.links.listens_for(link, user);
        self.links.listens_as(link, "ubuntu", "server");
        assert!(self.links.serve(link));
        link
    }

    /// Whoever sends to `at` reaches the server `link`, and has its answer from there.
    fn takes(&self, link: u64, at: impl Into<SocketAddr>) -> SocketAddr {
        let at = at.into();
        let other = UdpSocket::bind((at.ip(), 0)).unwrap();
        other.set_read_timeout(Some(SOON)).unwrap();
        other.send_to(b"who is there?", at).unwrap();
        let mut room = [0; 100];
        let (count, whose) = loop {
            match self.links.receive(link, &mut room) {
                Err(AGAIN) => (self.raised.recv_timeout(SOON))
                    .unwrap_or_else(|_| panic!("nothing came by {at}")),
                came => break came.unwrap(),
            }
        };
        assert_eq!(&room[..count], b"who is there?");
        assert_eq!(whose, other.local_addr().unwrap());
        self.links.send(link, Some(whose), b"the guest").unwrap();
        let (count, from) = other.recv_from(&mut room).expect("no answer came");
        assert_eq!((&room[..count], from), (&b"the guest"[..], at));
        whose
    }

    /// Where each listener is at localhost, as was told last, by the guest's port and in the order
    /// in which they began.
    fn told(&self) -> Vec<(u16, AtLocalhost)> {
        let last = self.told.try_iter().last().expect("nothing was told");
        last.iter().map(|it| (it.port, it.localhost)).collect()
    }

    /// Whoever connects to `at` reaches the server `place`, whose own port the guest sees.
    fn answers(&self, place: u64, at: impl Into<SocketAddr>) -> (u64, TcpStream) {
        let at = at.into();
        let other = TcpStream::connect(at).unwrap_or_else(|why| panic!("{at}: {why}"));
        while self.links.state(place) & BYTES == 0 {
            (self.raised.recv_timeout(SOON)).unwrap_or_else(|_| panic!("nobody came by {at}"));
            while self.links.news(&mut [0; 4]) > 0 {}
        }
        let (link, whose) = self.links.accept(place, None).unwrap();
        assert_eq!(whose, other.local_addr().unwrap());
        let here = self.links.here(link).unwrap();
        assert_eq!(here.ip(), at.ip());
        assert_eq!(here.port(), self.links.here(place).unwrap().port());
        (link, other)
    }
}

fn is_refused(at: impl Into<SocketAddr>) -> bool {
    TcpStream::connect(at.into()).is_err()
}

#[test]
fn x_fr7_each_kind_of_server_is_at_localhost_until_it_stops() {
    let guest = Guest::new(Every);
    for (ip, reached) in [
        (EVERY_IPV4, &[IPV4][..]),
        (EVERY, &[IPV6, IPV4]),
        (IPV4, &[IPV4]),
        (IPV6, &[IPV6]),
    ] {
        let port = free();
        // Twice, as when a server is started again: its last connections still end.
        for _ in 0..2 {
            let place = guest.listens(1000, ip, port);
            assert_eq!(guest.told(), [(port, AtLocalhost::At(port))], "{ip}");
            // Whoever comes next has a socket too.
            for at in reached.iter().chain(reached) {
                let (link, _other) = guest.answers(place, (*at, port));
                guest.links.close(link);
            }
            guest.links.close(place);
            assert_eq!(guest.told(), []);
            for at in reached {
                assert!(is_refused((*at, port)), "{ip} is still at {at}");
            }
        }
    }
}

#[test]
fn x_fr7_a_server_that_the_rule_does_not_open_leaves_localhost_to_the_host() {
    let guest = Guest::new(Nothing);
    for ip in [EVERY_IPV4, EVERY, IPV4, IPV6] {
        let port = free();
        let place = guest.listens(1000, ip, port);
        // It is told of all the same, with whose it is.
        let all = guest.told.try_iter().last().unwrap();
        let expected = Listening {
            port,
            protocol: Protocol::Tcp,
            user: 1000,
            for_localhost: true,
            localhost: AtLocalhost::Not,
            program: Program {
                group: "ubuntu".to_owned(),
                name: "server".to_owned(),
            },
        };
        assert_eq!(all, [expected], "{ip}");
        for at in [IPV4, IPV6] {
            assert!(is_refused((at, port)), "{ip} is at {at}");
            drop(TcpListener::bind((at, port)).expect("the guest has it at localhost"));
        }
        if ip.is_unspecified() {
            let (link, _other) = guest.answers(place, (own_address(), port));
            guest.links.close(link);
        }
        guest.links.close(place);
        guest.told();
    }
}

#[test]
fn x_fr7_a_change_of_the_rule_holds_at_once_and_ends_no_connection() {
    for ip in [EVERY_IPV4, IPV4] {
        let guest = Guest::new(Nothing);
        let (port, other_port) = (free(), free());
        let place = guest.listens(1000, ip, port);
        assert_eq!(guest.told(), [(port, AtLocalhost::Not)]);

        guest.rules.set(Arc::new(Every));
        assert_eq!(guest.told(), [(port, AtLocalhost::At(port))]);
        let (link, mut stays) = guest.answers(place, (IPV4, port));

        guest.rules.set(Arc::new(To(vec![(1000, other_port)])));
        assert_eq!(guest.told(), [(port, AtLocalhost::At(other_port))]);
        assert!(is_refused((IPV4, port)), "it is still where it was");
        guest
            .links
            .close(guest.answers(place, (IPV4, other_port)).0);

        guest.rules.set(Arc::new(Nothing));
        assert_eq!(guest.told(), [(port, AtLocalhost::Not)]);
        assert!(is_refused((IPV4, other_port)));
        // The same again is no news.
        guest.rules.set(Arc::new(Nothing));
        assert!(guest.told.try_recv().is_err());

        stays.set_read_timeout(Some(SOON)).unwrap();
        guest.links.finish(link);
        assert_eq!(stays.read(&mut [0; 1]).unwrap(), 0, "it ended by itself");
        guest.links.close(link);
        guest.links.close(place);
    }
}

#[test]
fn x_fr7_a_port_of_a_program_of_the_hosts_stays_that_programs() {
    for ip in [EVERY_IPV4, EVERY, IPV4] {
        let guest = Guest::new(Every);
        let host = TcpListener::bind((IPV4, 0)).unwrap();
        let port = host.local_addr().unwrap().port();
        // It listens without an error.
        let place = guest.listens(1000, ip, port);
        assert_eq!(guest.told(), [(port, AtLocalhost::Taken(port))], "{ip}");
        let other = TcpStream::connect((IPV4, port)).unwrap();
        assert_eq!(host.accept().unwrap().1, other.local_addr().unwrap());
        assert_eq!(guest.links.state(place) & BYTES, 0, "{ip}");
        drop((host, other));
        // No host says when its program lets go: the next change has it.
        guest.rules.set(Arc::new(Every));
        assert_eq!(guest.told(), [(port, AtLocalhost::At(port))], "{ip}");
        guest.links.close(guest.answers(place, (IPV4, port)).0);
        guest.links.close(place);
    }
}

/// Windows says that to the program outside the container alone, which `reach_handed.rs` tests.
#[cfg(unix)]
#[test]
fn x_fr7_a_program_of_the_hosts_at_every_address_keeps_localhost_too() {
    let guest = Guest::new(Every);
    let host = TcpListener::bind((EVERY_IPV4, 0)).unwrap();
    let port = host.local_addr().unwrap().port();
    let place = guest.listens(1000, IPV4, port);
    assert_eq!(guest.told(), [(port, AtLocalhost::Taken(port))]);
    let other = TcpStream::connect((IPV4, port)).unwrap();
    assert_eq!(host.accept().unwrap().1, other.local_addr().unwrap());
    guest.links.close(place);
}

#[test]
fn x_fr7_the_first_of_two_users_has_the_port_and_the_other_has_it_next() {
    let wanted = free();
    let guest = Guest::new(To(vec![(1, wanted), (2, wanted)]));
    let ports = [free(), free(), free()];
    let first = guest.listens(1, IPV4, ports[0]);
    let second = guest.listens(2, IPV4, ports[1]);
    // Localhost is one place, whichever kind of address leads there.
    let third = guest.listens(2, IPV6, ports[2]);
    let (at, taken) = (AtLocalhost::At(wanted), AtLocalhost::Taken(wanted));
    let [one, two, three] = ports;
    assert_eq!(guest.told(), [(one, at), (two, taken), (three, taken)]);
    assert!(is_refused((IPV6, wanted)));
    guest.links.close(guest.answers(first, (IPV4, wanted)).0);

    guest.links.close(first);
    // Those of one user are not in each other's way.
    assert_eq!(guest.told(), [(two, at), (three, at)]);
    guest.links.close(guest.answers(second, (IPV4, wanted)).0);
    guest.links.close(guest.answers(third, (IPV6, wanted)).0);
    guest.links.close(second);
    guest.links.close(third);
}

/// Whether nobody has the port for datagrams there.
fn is_free(at: IpAddr, port: u16) -> bool {
    UdpSocket::bind((at, port)).is_ok()
}

#[test]
fn x_fr7_each_kind_of_server_for_datagrams_is_at_localhost_until_it_closes() {
    let guest = Guest::new(Every);
    for (ip, reached) in [
        (EVERY_IPV4, &[IPV4][..]),
        (EVERY, &[IPV6, IPV4]),
        (IPV4, &[IPV4]),
        (IPV6, &[IPV6]),
    ] {
        let port = free();
        for _ in 0..2 {
            let link = guest.serves(1000, ip, port);
            assert_eq!(guest.told(), [(port, AtLocalhost::At(port))], "{ip}");
            for at in reached.iter().chain(reached) {
                guest.takes(link, (*at, port));
            }
            if ip.is_unspecified() {
                guest.takes(link, (own_address(), port));
            }
            guest.links.close(link);
            assert_eq!(guest.told(), []);
            for at in reached {
                assert!(is_free(*at, port), "{ip} is still at {at}");
            }
        }
    }
}

#[test]
fn x_fr7_a_server_for_datagrams_that_the_rule_does_not_open_leaves_localhost_to_the_host() {
    let guest = Guest::new(Nothing);
    for ip in [EVERY_IPV4, EVERY, IPV4, IPV6] {
        let port = free();
        let link = guest.serves(1000, ip, port);
        let all = guest.told.try_iter().last().unwrap();
        let expected = Listening {
            port,
            protocol: Protocol::Udp,
            user: 1000,
            for_localhost: true,
            localhost: AtLocalhost::Not,
            program: Program {
                group: "ubuntu".to_owned(),
                name: "server".to_owned(),
            },
        };
        assert_eq!(all, [expected], "{ip}");
        for at in [IPV4, IPV6] {
            // To macOS a socket that hears what is sent to every computer has the port at every address
            // of IPv4. What comes to it at localhost is still nobody's, as below.
            let hears_all = cfg!(target_os = "macos") && ip.is_unspecified() && at == IPV4;
            assert!(hears_all || is_free(at, port), "{ip} is at {at}");
        }
        if ip.is_unspecified() {
            let of_host = UdpSocket::bind((IPV4, 0)).unwrap();
            // On some hosts that nobody is there is told at once.
            let _ = of_host.send_to(b"is localhost open?", (IPV4, port));
            // The first that the guest hears is this one.
            guest.takes(link, (own_address(), port));
        }
        guest.links.close(link);
        guest.told();
    }
}

#[test]
fn x_fr7_a_change_of_the_rule_holds_at_once_for_datagrams() {
    for ip in [EVERY_IPV4, IPV4] {
        let guest = Guest::new(Nothing);
        let (port, other_port) = (free(), free());
        let link = guest.serves(1000, ip, port);
        guest.rules.set(Arc::new(Every));
        assert_eq!(guest.told(), [(port, AtLocalhost::At(port))]);
        guest.takes(link, (IPV4, port));

        guest.rules.set(Arc::new(To(vec![(1000, other_port)])));
        assert_eq!(guest.told(), [(port, AtLocalhost::At(other_port))]);
        assert!(is_free(IPV4, port), "it is still where it was");
        guest.takes(link, (IPV4, other_port));

        guest.rules.set(Arc::new(Nothing));
        assert_eq!(guest.told(), [(port, AtLocalhost::Not)]);
        assert!(is_free(IPV4, other_port));
        guest.links.close(link);
    }
}

#[test]
fn x_fr7_a_port_for_datagrams_of_a_program_of_the_hosts_stays_that_programs() {
    for ip in [EVERY_IPV4, EVERY, IPV4] {
        let guest = Guest::new(Every);
        let host = UdpSocket::bind((IPV4, 0)).unwrap();
        let port = host.local_addr().unwrap().port();
        let link = guest.serves(1000, ip, port);
        assert_eq!(guest.told(), [(port, AtLocalhost::Taken(port))], "{ip}");
        let other = UdpSocket::bind((IPV4, 0)).unwrap();
        other.send_to(b"host?", (IPV4, port)).unwrap();
        host.set_read_timeout(Some(SOON)).unwrap();
        assert_eq!(host.recv(&mut [0; 100]).unwrap(), 5);
        assert_eq!(guest.links.receive(link, &mut [0; 100]), Err(AGAIN), "{ip}");
        drop(host);
        guest.rules.set(Arc::new(Every));
        assert_eq!(guest.told(), [(port, AtLocalhost::At(port))], "{ip}");
        guest.takes(link, (IPV4, port));
        guest.links.close(link);
    }
}

#[test]
fn x_fr7_a_port_for_connections_is_none_for_datagrams() {
    let wanted = free();
    let guest = Guest::new(To(vec![(1, wanted), (2, wanted)]));
    let (one, two) = (free(), free());
    let place = guest.listens(1, IPV4, one);
    let link = guest.serves(2, IPV4, two);
    let at = AtLocalhost::At(wanted);
    assert_eq!(guest.told(), [(one, at), (two, at)]);
    guest.links.close(guest.answers(place, (IPV4, wanted)).0);
    guest.takes(link, (IPV4, wanted));
    guest.links.close(place);
    guest.links.close(link);
}

/// As the server of a program that then speaks with the first who asked alone.
#[test]
fn x_fr7_a_socket_for_one_other_side_is_no_server() {
    let guest = Guest::new(Every);
    let port = free();
    let link = guest.serves(1000, EVERY_IPV4, port);
    let whose = guest.takes(link, (IPV4, port));
    guest.links.peer(link, Some(whose)).unwrap();
    assert_eq!(guest.told(), []);
    let make = makes(true).unwrap();
    guest.links.peer_with(link, None, Some(&*make.now)).unwrap();
    assert_eq!(guest.told(), [(port, AtLocalhost::At(port))]);
    guest.takes(link, (IPV4, port));
    guest.links.close(link);
}

/// As Android's network is: a server for the guest alone has no socket of the host's at all.
#[test]
fn x_fr7_without_a_rule_nothing_is_asked_of_a_place() {
    let links = Links::new(&[], || {});
    for ip in [EVERY_IPV4, EVERY, IPV4, IPV6] {
        let asked = links.bind_ruled((ip, free()).into(), false, || panic!("{ip}"));
        assert_eq!(asked, None);
    }
    let guest = Guest::new(Every);
    // One whose port the kernel chose is for answers to it.
    let wanted = Wanted {
        serves: false,
        ..SERVES
    };
    for ip in [EVERY_IPV4, EVERY, IPV4, IPV6] {
        let at = (ip, free()).into();
        let asked = [
            links.datagrams_ruled(at, SERVES, || panic!("{ip}")),
            (guest.links).datagrams_ruled(at, wanted, || panic!("{ip}")),
        ];
        assert_eq!(asked, [None, None]);
    }
}
