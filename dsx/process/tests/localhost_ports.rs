//! What the user chose for an app's port, from the service's word to the host's localhost: the
//! rule goes over the connection the kernel's process has with the service, and real sockets of the
//! host open and close by it.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_kernel::apart::{Done, Make};
use dsx_kernel::datagrams::{Wanted, AGAIN};
use dsx_kernel::links::{Links, BYTES};
use dsx_kernel::listens::Told;
use dsx_kernel::localhost::Localhost;
use dsx_process::localhost_ports::{at_first, told, Given};
use dsx_protocol::host_api::types::{ListeningPort, LocalhostPort, LocalhostPorts};
use dsx_protocol::kernel_memory::{accept, answer, tell_localhost_ports};
use dsx_transport::{memory, Connection, Connector, FrameSender, Listener};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::ops::Range;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(10);
const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const BUILD: &str = "a test";
/// The Android users of two apps.
const NOTES: u32 = 10_123;
const MAPS: u32 = 10_124;

#[cfg(windows)]
mod host {
    pub use dsx_process::localhost::opens;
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
}
#[cfg(unix)]
mod host {
    use dsx_kernel::localhost::{Opens, Own};
    use std::sync::Arc;

    pub fn opens() -> Arc<dyn Opens> {
        Arc::new(Own)
    }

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

/// A port that nobody has, for connections or for datagrams, and that no other test of this program
/// is given: they run beside each other. The host gives the ones it chooses itself, for sockets that
/// ask for any, from 32768 on, so none of those gets this one meanwhile.
fn free() -> u16 {
    static PORTS: Mutex<Range<u16>> = Mutex::new(20011..32768);
    let nobody_has = |port: &u16| {
        [IpAddr::V4(Ipv4Addr::UNSPECIFIED), LOCALHOST]
            .into_iter()
            .all(|ip| {
                TcpListener::bind((ip, *port)).is_ok() && UdpSocket::bind((ip, *port)).is_ok()
            })
    };
    let port = PORTS.lock().unwrap().find(nobody_has);
    port.expect("nobody has one of the ports")
}

/// The guest's network, with the service at the other end of its kernel's connection.
struct Guest {
    links: Links,
    raised: Receiver<()>,
    told: Receiver<Vec<ListeningPort>>,
    service: Box<dyn FrameSender>,
    _connection: Box<dyn Connection>,
}

impl Guest {
    fn new() -> Self {
        // It has this process ready for sockets.
        free();
        let rules = at_first(false, true).expect("a service gives the rule");
        let (raise, raised) = channel();
        let raise = Mutex::new(raise);
        let (tell, heard) = channel();
        let tell = Mutex::new(tell);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        })
        .with_listening(Told::new(move |all| {
            let _ = tell
                .lock()
                .unwrap()
                .send(all.into_iter().map(told).collect());
        }))
        .with_localhost(Some(Localhost::new(rules.clone(), host::opens())));
        let (mut listener, mut connector) = memory::pair();
        let kernels = connector.connect(SOON).unwrap();
        std::thread::spawn(move || {
            let follow = |rule| rules.set(Arc::new(Given::new(rule)));
            answer(kernels, BUILD, &Default::default, &follow, &|_| {});
        });
        let mut connection = listener.accept(Some(SOON)).unwrap();
        accept(&mut *connection, BUILD).unwrap();
        Self {
            links,
            raised,
            told: heard,
            service: connection.try_clone_sender().unwrap(),
            _connection: connection,
        }
    }

    /// The user opens these ports: whose, the guest's port and the host's.
    fn opens(&mut self, ports: &[(u32, u16, u16)]) {
        let ports = ports.iter().map(|&(uid, port, host_port)| LocalhostPort {
            uid,
            port: port.into(),
            open: true,
            host_port: host_port.into(),
            ..Default::default()
        });
        let rule = LocalhostPorts {
            open_by_default: false,
            ports: ports.collect(),
        };
        tell_localhost_ports(&mut *self.service, rule).unwrap();
    }

    /// Every port is open but for these: the control group, its port, whether that is open, and
    /// the host's port.
    fn chooses(&mut self, ports: &[(&str, u16, bool, u16)]) {
        let ports = (ports.iter()).map(|&(group, port, open, host_port)| LocalhostPort {
            group: group.into(),
            port: port.into(),
            open,
            host_port: host_port.into(),
            ..Default::default()
        });
        let rule = LocalhostPorts {
            open_by_default: true,
            ports: ports.collect(),
        };
        tell_localhost_ports(&mut *self.service, rule).unwrap();
    }

    /// The app of `user` listens at localhost, and at no other address.
    fn listens(&self, user: u32, port: u16) -> u64 {
        self.listens_in("apps", user, port)
    }

    /// The same for a program in the control group `group`.
    fn listens_in(&self, group: &str, user: u32, port: u16) -> u64 {
        let bound = self.links.bind_ruled((LOCALHOST, port).into(), false, make);
        let place = bound.expect("a rule is there").unwrap();
        self.links.listens_for(place, user);
        self.links.listens_as(place, group, "server");
        self.links.listen(place, None, 8).unwrap();
        place
    }

    /// Waits until the service hears of the one server that it is `at` the host's port, or that
    /// another has it.
    fn is(&self, at: u16, taken: bool) {
        loop {
            let all = (self.told.recv_timeout(SOON))
                .unwrap_or_else(|_| panic!("nothing came of {at}, {taken}"));
            let [one] = &all[..] else { continue };
            assert!(one.at_localhost);
            if (one.localhost_port, one.localhost_taken) == (at.into(), taken) {
                return;
            }
        }
    }

    /// Waits until the service hears that each group's one server is at that port of the host, or
    /// at none where it is 0.
    fn are(&self, expected: &[(&str, u16)]) {
        loop {
            let all = (self.told.recv_timeout(SOON))
                .unwrap_or_else(|_| panic!("nothing came of {expected:?}"));
            let is = |&(group, at): &(&str, u16)| {
                (all.iter()).any(|one| one.group == group && one.localhost_port == at.into())
            };
            if all.len() == expected.len() && expected.iter().all(is) {
                return;
            }
        }
    }

    /// Whoever connects to the host's `port` reaches the server `place`.
    fn answers(&self, place: u64, port: u16) -> (u64, TcpStream) {
        let other = TcpStream::connect((LOCALHOST, port)).unwrap();
        while self.links.state(place) & BYTES == 0 {
            self.raised.recv_timeout(SOON).expect("nobody came");
            while self.links.news(&mut [0; 4]) > 0 {}
        }
        let (link, whose): (u64, SocketAddr) = self.links.accept(place, None).unwrap();
        assert_eq!(whose, other.local_addr().unwrap(), "who came to {port}");
        (link, other)
    }
}

fn is_refused(port: u16) -> bool {
    TcpStream::connect((LOCALHOST, port)).is_err()
}

#[test]
fn fr28_an_apps_port_opens_at_the_hosts_localhost_when_the_user_says_so() {
    let mut guest = Guest::new();
    let port = free();
    let place = guest.listens(NOTES, port);
    guest.is(0, false);
    assert!(is_refused(port), "{port} is open before the user said so");

    guest.opens(&[(NOTES, port, port)]);
    guest.is(port, false);
    let (link, mut stays) = guest.answers(place, port);

    // Shut again: no one else comes in, and who is there stays.
    guest.opens(&[]);
    guest.is(0, false);
    assert!(is_refused(port));
    stays.set_read_timeout(Some(SOON)).unwrap();
    guest.links.finish(link);
    assert_eq!(stays.read(&mut [0; 1]).unwrap(), 0, "it ended by itself");
    guest.links.close(link);

    guest.opens(&[(NOTES, port, port)]);
    guest.is(port, false);
    guest.links.close(place);
    // Another app has the same port now, which the user did not open.
    let other = guest.listens(MAPS, port);
    guest.is(0, false);
    assert!(is_refused(port), "another app's server is open");
    guest.links.close(other);
    // The choice stands when the app listens again.
    let place = guest.listens(NOTES, port);
    guest.is(port, false);
    guest.links.close(guest.answers(place, port).0);
    guest.links.close(place);
}

#[test]
fn fr28_an_apps_port_opens_at_another_port_of_the_host() {
    let mut guest = Guest::new();
    let host = TcpListener::bind((LOCALHOST, 0)).unwrap();
    let port = host.local_addr().unwrap().port();
    let place = guest.listens(NOTES, port);
    guest.is(0, false);

    guest.opens(&[(NOTES, port, port)]);
    guest.is(0, true);
    // The host's program keeps answering.
    let to_host = TcpStream::connect((LOCALHOST, port)).unwrap();
    assert_eq!(host.accept().unwrap().1, to_host.local_addr().unwrap());

    let another = free();
    guest.opens(&[(NOTES, port, another)]);
    guest.is(another, false);
    guest.links.close(guest.answers(place, another).0);
    let to_host = TcpStream::connect((LOCALHOST, port)).unwrap();
    assert_eq!(host.accept().unwrap().1, to_host.local_addr().unwrap());
    guest.links.close(place);
}

/// A server of names has one number for both.
#[test]
fn l_fr20_a_port_of_udp_is_turned_off_and_moved_by_itself() {
    let mut guest = Guest::new();
    let port = free();
    guest.chooses(&[]);
    let place = guest.listens_in("ubuntu", 0, port);
    guest.are(&[("ubuntu", port)]);
    let wanted = Wanted {
        exact: true,
        serves: true,
        ..Wanted::default()
    };
    let at = (LOCALHOST, port).into();
    let opened = (guest.links).datagrams_ruled(at, wanted, || makes(true));
    let link = opened.expect("a rule is there").unwrap();
    guest.links.listens_for(link, 0);
    guest.links.listens_as(link, "ubuntu", "server");
    assert!(guest.links.serve(link));
    // Of TCP and of UDP, where the host's programs reach them.
    let are = |tcp: u16, udp: u16| loop {
        let all = (guest.told.recv_timeout(SOON))
            .unwrap_or_else(|_| panic!("nothing came of {tcp}, {udp}"));
        let mut all: Vec<_> = (all.iter()).map(|it| (it.udp, it.localhost_port)).collect();
        all.sort_unstable();
        if all == [(false, tcp.into()), (true, udp.into())] {
            break;
        }
    };
    are(port, port);
    let is_free = || UdpSocket::bind((LOCALHOST, port)).is_ok();
    assert!(!is_free());

    let say = |service: &mut Box<dyn FrameSender>, open, host_port: u16| {
        let rule = LocalhostPorts {
            open_by_default: true,
            ports: vec![LocalhostPort {
                group: "ubuntu".into(),
                port: port.into(),
                open,
                host_port: host_port.into(),
                udp: true,
                ..Default::default()
            }],
        };
        tell_localhost_ports(&mut **service, rule).unwrap();
    };
    say(&mut guest.service, false, port);
    are(port, 0);
    assert!(is_free());
    let another = free();
    say(&mut guest.service, true, another);
    are(port, another);
    let asks = UdpSocket::bind((LOCALHOST, 0)).unwrap();
    asks.set_read_timeout(Some(SOON)).unwrap();
    asks.send_to(b"who?", (LOCALHOST, another)).unwrap();
    let mut room = [0; 100];
    let (count, whose) = loop {
        match guest.links.receive(link, &mut room) {
            Err(AGAIN) => guest.raised.recv_timeout(SOON).expect("nothing came"),
            came => break came.unwrap(),
        }
    };
    assert_eq!(&room[..count], b"who?");
    guest.links.send(link, Some(whose), b"ubuntu").unwrap();
    let (count, from) = asks.recv_from(&mut room).unwrap();
    assert_eq!(&room[..count], b"ubuntu");
    assert_eq!(from, (LOCALHOST, another).into());
    guest.links.close(link);
    guest.links.close(place);
}

/// Two distributions on one kernel, each a control group, with servers of the same user.
#[test]
fn l_fr20_a_port_turned_off_in_one_distribution_leaves_the_others_open() {
    let mut guest = Guest::new();
    let (ubuntu, zorin, another) = (free(), free(), free());
    guest.chooses(&[]);
    let places = [("ubuntu", ubuntu), ("zorin", zorin)]
        .map(|(group, port)| guest.listens_in(group, 0, port));
    guest.are(&[("ubuntu", ubuntu), ("zorin", zorin)]);

    guest.chooses(&[
        ("ubuntu", ubuntu, false, ubuntu),
        ("ubuntu", zorin, false, zorin),
    ]);
    guest.are(&[("ubuntu", 0), ("zorin", zorin)]);
    assert!(is_refused(ubuntu));
    guest.links.close(guest.answers(places[1], zorin).0);

    guest.chooses(&[("ubuntu", ubuntu, true, another)]);
    guest.are(&[("ubuntu", another), ("zorin", zorin)]);
    assert!(is_refused(ubuntu));
    guest.links.close(guest.answers(places[0], another).0);
    guest.links.close(guest.answers(places[1], zorin).0);
    for place in places {
        guest.links.close(place);
    }
}
