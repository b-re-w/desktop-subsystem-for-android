//! A connection that leaves the computer, over a socket of the host's.
#![cfg(windows)]

use dsx_kernel::apart::{Done, Make};
use dsx_kernel::links::{
    Fetch, Fetched, KeepAlive, Links, Setting, BROKEN, BYTES, ENDED, MADE, SPACE,
};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;
use windows_sys::Win32::Networking::WinSock::{
    getsockopt, WSASocketW, AF_INET, AF_INET6, INVALID_SOCKET, IPPROTO_TCP, SOCK_STREAM,
    SOL_SOCKET, SO_KEEPALIVE, TCP_KEEPCNT, TCP_KEEPIDLE, TCP_KEEPINTVL, WSA_FLAG_NO_HANDLE_INHERIT,
    WSA_FLAG_OVERLAPPED,
};

const SOON: Duration = Duration::from_secs(10);

struct Guest {
    links: Links,
    raised: Receiver<()>,
}

/// The address the computer reaches others from; choosing it sends nothing.
fn own_address() -> std::net::IpAddr {
    let from = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    (from.connect("192.0.2.1:9")).expect("the computer has a network");
    let own = from.local_addr().unwrap().ip();
    assert!(!own.is_loopback() && !own.is_unspecified());
    own
}

/// A socket as a guest process makes one.
fn socket() -> usize {
    socket_of(AF_INET)
}

fn socket_of(family: u16) -> usize {
    // SAFETY: the call takes values only.
    let socket = unsafe {
        WSASocketW(
            family.into(),
            SOCK_STREAM,
            IPPROTO_TCP,
            std::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    assert_ne!(socket, INVALID_SOCKET);
    socket
}

impl Guest {
    fn new() -> Self {
        // It has this process ready for sockets.
        drop(TcpListener::bind("127.0.0.1:0").unwrap());
        let (raise, raised) = channel();
        let raise = std::sync::Mutex::new(raise);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        });
        Self { links, raised }
    }

    fn wait(&self, link: u64, states: u64) -> u64 {
        loop {
            let state = self.links.state(link);
            if state & states != 0 {
                return state;
            }
            self.raised.recv_timeout(SOON).expect("nobody was told");
            while self.links.news(&mut [0; 4]) > 0 {}
        }
    }

    fn connected(&self) -> (u64, TcpStream) {
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let link = (self.links)
            .connect(socket(), None, other.local_addr().unwrap())
            .unwrap();
        assert_eq!(self.wait(link, MADE | ENDED) & MADE, MADE);
        let (stream, from) = other.accept().unwrap();
        stream.set_read_timeout(Some(SOON)).unwrap();
        assert_eq!(self.links.here(link), Some(from));
        (link, stream)
    }

    fn send(&self, link: u64, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            assert_eq!(self.wait(link, SPACE | BROKEN) & BROKEN, 0);
            let (to, room) = self.links.space(link);
            let count = room.min(bytes.len());
            // SAFETY: the room is this side's until it says `sent`.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, count) };
            self.links.sent(link, count);
            bytes = &bytes[count..];
        }
    }

    fn receive(&self, link: u64, length: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        while bytes.len() < length && self.wait(link, BYTES | ENDED) & BYTES != 0 {
            let (from, count) = self.links.waiting(link);
            // SAFETY: the bytes stay until this side says `taken`.
            bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(from, count) });
            self.links.taken(link, count);
        }
        bytes
    }
}

#[test]
fn fr28_what_is_sent_over_a_socket_of_the_hosts_arrives_and_is_answered() {
    let guest = Guest::new();
    let (link, mut other) = guest.connected();
    guest.links.set(link, Setting::NoDelay(true));
    let much: Vec<u8> = (0..1 << 20).map(|at: u32| (at % 251) as u8).collect();
    let answer = std::thread::spawn(move || {
        let mut bytes = vec![0; 1 << 20];
        other.read_exact(&mut bytes).unwrap();
        other.write_all(&bytes).unwrap();
        bytes
    });
    guest.send(link, &much);
    assert!(guest.receive(link, much.len()) == much);
    assert!(answer.join().unwrap() == much);
    // The other side ended it well: that is no error.
    assert_eq!(guest.receive(link, 1), []);
    assert_eq!(guest.links.error(link), 0);
    guest.links.close(link);
}

#[test]
fn fr28_the_host_asks_after_the_other_side_as_the_program_said() {
    let guest = Guest::new();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let socket = socket();
    let link = (guest.links)
        .connect(socket, None, other.local_addr().unwrap())
        .unwrap();
    assert_eq!(guest.wait(link, MADE | ENDED) & MADE, MADE);
    let says = |level, name| {
        let (mut value, mut size) = (0_u32, 4);
        // SAFETY: the socket is open until the link is closed, and both pointers are to locals of
        // the sizes the call is told.
        let error = unsafe { getsockopt(socket, level, name, (&raw mut value).cast(), &mut size) };
        assert_eq!(error, 0);
        value
    };
    let asks = KeepAlive {
        quiet: 60,
        again: 7,
        questions: 4,
    };
    guest.links.set(link, Setting::KeepAlive(Some(asks)));
    assert_ne!(says(SOL_SOCKET, SO_KEEPALIVE), 0);
    assert_eq!(says(IPPROTO_TCP, TCP_KEEPIDLE), 60);
    assert_eq!(says(IPPROTO_TCP, TCP_KEEPINTVL), 7);
    assert_eq!(says(IPPROTO_TCP, TCP_KEEPCNT), 4);
    guest.links.set(link, Setting::KeepAlive(None));
    assert_eq!(says(SOL_SOCKET, SO_KEEPALIVE), 0);
    guest.links.close(link);
}

#[test]
fn fr28_either_side_may_end_first_and_still_take_what_comes() {
    let guest = Guest::new();
    let (link, mut other) = guest.connected();
    guest.send(link, b"the last");
    guest.links.finish(link);
    let mut bytes = Vec::new();
    other.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"the last");
    other.write_all(b"an answer").unwrap();
    assert_eq!(guest.receive(link, 9), b"an answer");
    guest.links.close(link);

    let (link, mut other) = guest.connected();
    other.shutdown(Shutdown::Write).unwrap();
    assert_eq!(guest.wait(link, ENDED) & BROKEN, 0);
    guest.send(link, b"still here");
    guest.links.close(link);
    let mut bytes = Vec::new();
    other.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"still here");
}

#[test]
fn fr28_a_connection_nobody_takes_or_that_is_torn_says_so() {
    const ECONNREFUSED: i32 = 111;
    const ECONNRESET: i32 = 104;
    let guest = Guest::new();
    // A port that is held and not listened at: one let go may be the next socket's of anybody.
    let here = "127.0.0.1:0".parse().unwrap();
    let held = guest.links.bind(socket(), here, false).unwrap();
    let nobody = guest.links.here(held).unwrap();
    let link = guest.links.connect(socket(), None, nobody).unwrap();
    assert_eq!(guest.wait(link, MADE | ENDED) & MADE, 0);
    assert_eq!(guest.links.error(link), ECONNREFUSED);
    assert_eq!(guest.links.error(link), 0);
    guest.links.close(link);
    guest.links.close(held);

    // Unread bytes have the host reset the connection when it is closed.
    let (link, other) = guest.connected();
    guest.send(link, b"nobody reads this");
    other.peek(&mut [0; 1]).unwrap();
    drop(other);
    guest.wait(link, BROKEN);
    assert_eq!(guest.links.error(link), ECONNRESET);
    guest.links.close(link);
}

#[test]
fn fr28_a_connection_given_up_before_it_is_made_goes() {
    let guest = Guest::new();
    // An address for documents, which nobody has.
    let to: SocketAddr = "192.0.2.1:9".parse().unwrap();
    if let Ok(link) = guest.links.connect(socket(), None, to) {
        assert_eq!(guest.links.state(link) & MADE, 0);
        guest.links.close(link);
        assert_eq!(guest.links.state(link), ENDED | BROKEN);
    }
}

mod listens {
    use super::{own_address, socket, socket_of, Done, Guest, Make, AF_INET, AF_INET6, SOON};
    use dsx_kernel::links::{BROKEN, BYTES, ENDED, MADE};
    use dsx_kernel::listens::{AtLocalhost, Listening, Program, Told, AGAIN, WENT};
    use dsx_kernel::localhost::Protocol;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};

    fn listening(guest: &Guest) -> (u64, SocketAddr) {
        let here = "127.0.0.1:0".parse().unwrap();
        let place = guest.links.bind(socket(), here, false).unwrap();
        let here = guest.links.here(place).unwrap();
        assert_ne!(here.port(), 0);
        guest.links.listen(place, Some(socket()), 8).unwrap();
        (place, here)
    }

    #[test]
    fn fr28_others_connect_to_where_the_guest_listens() {
        let guest = Guest::new();
        let (place, here) = listening(&guest);
        assert_eq!(guest.links.accept(place, Some(socket())), Err(AGAIN));
        // More than one, as each needs a socket made for it.
        let others: Vec<_> = (0..3).map(|_| TcpStream::connect(here).unwrap()).collect();
        for mut other in others {
            guest.wait(place, BYTES);
            let (link, whose) = guest.links.accept(place, Some(socket())).unwrap();
            assert_eq!(whose, other.local_addr().unwrap());
            assert_eq!(guest.links.here(link), Some(here));
            assert_eq!(guest.links.state(link) & (MADE | ENDED | BROKEN), MADE);
            other.set_read_timeout(Some(SOON)).unwrap();
            other.write_all(b"hello").unwrap();
            assert_eq!(guest.receive(link, 5), b"hello");
            guest.send(link, b"you too");
            let mut back = [0; 7];
            other.read_exact(&mut back).unwrap();
            assert_eq!(&back, b"you too");
            guest.links.close(link);
            assert_eq!(other.read(&mut back).unwrap(), 0);
        }
        assert_eq!(guest.links.state(place), 0);
        guest.links.close(place);
        assert_eq!(guest.links.state(place), ENDED | BROKEN);
    }

    /// Android has no address of its own to be reached at: whoever listens on every address is
    /// reached at the computer's, as other devices of its network do.
    #[test]
    fn fr28_who_listens_on_every_address_is_reached_at_the_computers_own_on_its_network() {
        let own = own_address();
        let guest = Guest::new();
        let anywhere = "0.0.0.0:0".parse().unwrap();
        let place = guest.links.bind(socket(), anywhere, false).unwrap();
        guest.links.listen(place, Some(socket()), 8).unwrap();
        let port = guest.links.here(place).unwrap().port();
        let mut other = TcpStream::connect((own, port)).unwrap();
        guest.wait(place, BYTES);
        let (link, whose) = guest.links.accept(place, Some(socket())).unwrap();
        // The program sees who connected and at which address, with no address of a middle man.
        assert_eq!(whose, other.local_addr().unwrap());
        assert_eq!(guest.links.here(link), Some((own, port).into()));
        other.write_all(b"hello").unwrap();
        assert_eq!(guest.receive(link, 5), b"hello");
        guest.send(link, b"you too");
        other.set_read_timeout(Some(SOON)).unwrap();
        let mut back = [0; 7];
        other.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"you too");
    }

    #[test]
    fn fr28_the_ports_the_guests_programs_listen_on_are_told_as_they_change() {
        let mut guest = Guest::new();
        let (tell, told) = std::sync::mpsc::channel();
        guest.links = guest.links.with_listening(Told::new(move |ports| {
            tell.send(ports).unwrap();
        }));
        let anywhere = "127.0.0.1:0".parse().unwrap();
        let bind = || guest.links.bind(socket(), anywhere, false).unwrap();
        let listen = |place, backlog| {
            let next = Some(socket());
            guest.links.listen(place, next, backlog).unwrap();
        };
        let at = |place, user| Listening {
            port: guest.links.here(place).unwrap().port(),
            protocol: Protocol::Tcp,
            user,
            for_localhost: true,
            localhost: AtLocalhost::Not,
            program: Program::default(),
        };
        let (first, second) = (bind(), bind());
        guest.links.listens_for(first, 10_123);
        guest.links.listens_for(second, 1000);
        assert!(told.try_recv().is_err(), "a taken port is not listened on");
        listen(first, 8);
        let one = at(first, 10_123);
        assert_eq!(told.try_recv().unwrap(), std::slice::from_ref(&one));
        listen(first, 16);
        assert!(told.try_recv().is_err(), "nothing changed");
        listen(second, 8);
        let two = at(second, 1000);
        assert_eq!(told.try_recv().unwrap(), [one, two.clone()]);
        guest.links.close(first);
        assert_eq!(told.try_recv().unwrap(), [two]);
        // A place given up before anyone could connect to it is no news.
        guest.links.close(bind());
        assert!(told.try_recv().is_err());
        guest.links.close(second);
        assert_eq!(told.try_recv().unwrap(), []);
    }

    /// Two distributions have the same users, and each is in a control group of its own.
    #[test]
    fn l_fr20_a_listening_program_is_told_with_its_distribution_and_its_name() {
        let mut guest = Guest::new();
        let (tell, told) = std::sync::mpsc::channel();
        guest.links = guest.links.with_listening(Told::new(move |ports| {
            tell.send(ports).unwrap();
        }));
        let mut last = Vec::new();
        for (group, name) in [("ubuntu-24.04", "python3"), ("zorin-18-core", "node")] {
            let here = "127.0.0.1:0".parse().unwrap();
            let place = guest.links.bind(socket(), here, false).unwrap();
            guest.links.listens_for(place, 0);
            guest.links.listens_as(place, group, name);
            guest.links.listen(place, Some(socket()), 8).unwrap();
            last = told.try_recv().unwrap();
        }
        let whose: Vec<_> = (last.iter())
            .map(|one| (one.user, &*one.program.group, &*one.program.name))
            .collect();
        assert_eq!(
            whose,
            [(0, "ubuntu-24.04", "python3"), (0, "zorin-18-core", "node")]
        );
    }

    /// Every address of `port`, with a socket for it: of IPv4, and of both kinds.
    fn everywhere(port: u16) -> [(usize, SocketAddr); 2] {
        [
            (socket(), (std::net::Ipv4Addr::UNSPECIFIED, port).into()),
            (
                socket_of(AF_INET6),
                (std::net::Ipv6Addr::UNSPECIFIED, port).into(),
            ),
        ]
    }

    fn make() -> Option<Make<'static>> {
        let made = move |ipv6| Ok(socket_of(if ipv6 { AF_INET6 } else { AF_INET }));
        Some(Make {
            now: Box::new(made),
            later: std::sync::Arc::new(move |ipv6, done: Done| done(made(ipv6))),
        })
    }

    /// Who connects to that address would reach the host's program.
    #[test]
    fn fr28_a_port_the_host_has_at_an_address_of_its_network_is_not_given_to_the_guest() {
        let guest = Guest::new();
        for ip in [own_address(), std::net::Ipv4Addr::UNSPECIFIED.into()] {
            let host = TcpListener::bind((ip, 0)).unwrap();
            for (socket, at) in everywhere(host.local_addr().unwrap().port()) {
                let bound = guest.links.bind_with(socket, at, false, make);
                assert_eq!(bound, Err(98), "{at} beside a program at {ip}");
            }
        }
    }

    #[test]
    fn fr28_a_port_the_host_has_at_localhost_alone_is_the_guests_everywhere_else() {
        let own = own_address();
        for ipv6 in [false, true] {
            let guest = Guest::new();
            let host = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = host.local_addr().unwrap().port();
            let (socket, at) = everywhere(port)[usize::from(ipv6)];
            let place = guest.links.bind_with(socket, at, false, make).unwrap();
            assert!(guest.links.is_apart(place, || Some(make()?.later)));
            guest.links.listen(place, None, 8).unwrap();
            assert_eq!(guest.links.here(place), Some(at));
            // The host's program keeps what it has.
            let local = TcpStream::connect(("127.0.0.1", port)).unwrap();
            assert_eq!(host.accept().unwrap().1, local.local_addr().unwrap());
            let other = TcpStream::connect((own, port)).unwrap();
            guest.wait(place, BYTES);
            let (link, whose) = guest.links.accept(place, None).unwrap();
            assert_eq!(whose.port(), other.local_addr().unwrap().port());
            assert_eq!(whose.ip().to_canonical(), own);
            // Nobody takes the guest's connections from it later.
            assert!(TcpListener::bind((own, port)).is_err());
            guest.links.close(place);
            drop(TcpListener::bind((own, port)).expect("the guest gave the port up"));
            // As when the server is started again while a connection of it lasts.
            let (again, _) = everywhere(port)[usize::from(ipv6)];
            let place = guest.links.bind_with(again, at, false, make).unwrap();
            guest.links.close(place);
            guest.links.close(link);
        }
    }

    #[test]
    fn fr28_the_port_is_the_guests_alone_until_it_gives_it_up() {
        let guest = Guest::new();
        let (place, here) = listening(&guest);
        assert_eq!(guest.links.bind(socket(), here, false), Err(98));
        assert!(TcpListener::bind(here).is_err());
        let other = TcpStream::connect(here).unwrap();
        guest.wait(place, BYTES);
        // With nobody taken, whoever came sees the end too.
        guest.links.close(place);
        other.set_read_timeout(Some(SOON)).unwrap();
        assert!(!matches!((&other).read(&mut [0; 1]), Ok(1)));
        drop(other);
        assert!(TcpStream::connect(here).is_err());
    }

    /// As when a server is started again.
    #[test]
    fn fr28_a_port_is_taken_again_while_its_connections_last() {
        let guest = Guest::new();
        let (place, here) = listening(&guest);
        let mut other = TcpStream::connect(here).unwrap();
        guest.wait(place, BYTES);
        let (link, _) = guest.links.accept(place, Some(socket())).unwrap();
        guest.links.close(place);
        let place = guest.links.bind(socket(), here, false).unwrap();
        guest.links.listen(place, Some(socket()), 8).unwrap();
        let _another = TcpStream::connect(here).unwrap();
        guest.wait(place, BYTES);
        other.write_all(b"still").unwrap();
        assert_eq!(guest.receive(link, 5), b"still");
        // This side ends it, so that the host keeps the connection for a while.
        guest.links.close(link);
        guest.links.close(place);
        let place = guest.links.bind(socket(), here, false).unwrap();
        guest.links.close(place);
    }

    #[test]
    fn fr28_who_left_before_the_guest_asked_holds_up_nobody() {
        let guest = Guest::new();
        let (place, here) = listening(&guest);
        drop(TcpStream::connect(here).unwrap());
        let other = TcpStream::connect(here).unwrap();
        loop {
            guest.wait(place, BYTES);
            match guest.links.accept(place, Some(socket())) {
                Ok((link, whose)) => {
                    guest.links.close(link);
                    if whose == other.local_addr().unwrap() {
                        break;
                    }
                }
                Err(error) => assert_eq!(error, WENT),
            }
        }
        guest.links.close(place);
    }
}

mod datagrams {
    use super::{own_address, Done, Guest, Make, SOON};
    use dsx_kernel::datagrams::{Wanted, AGAIN};
    use dsx_kernel::links::{Setting, MADE, SPACE};
    use std::net::{SocketAddr, UdpSocket};
    use std::os::windows::io::IntoRawSocket;

    /// A socket as a guest process makes one.
    fn socket(ipv6: bool) -> usize {
        use windows_sys::Win32::Networking::WinSock as winsock;
        let family = if ipv6 {
            winsock::AF_INET6
        } else {
            winsock::AF_INET
        };
        // SAFETY: the call takes values only.
        unsafe {
            winsock::WSASocketW(
                family.into(),
                winsock::SOCK_DGRAM,
                winsock::IPPROTO_UDP,
                std::ptr::null(),
                0,
                winsock::WSA_FLAG_OVERLAPPED | winsock::WSA_FLAG_NO_HANDLE_INHERIT,
            )
        }
    }

    impl Guest {
        fn next(&self, link: u64, room: &mut [u8]) -> Result<(usize, SocketAddr), i32> {
            loop {
                match self.links.receive(link, room) {
                    Err(AGAIN) => {}
                    said => return said,
                }
                loop {
                    self.raised.recv_timeout(SOON).expect("nobody was told");
                    let mut news = [0; 4];
                    let count = self.links.news(&mut news);
                    if news[..count].contains(&link) {
                        break;
                    }
                }
            }
        }
    }

    fn any(ipv6: bool, port: u16) -> SocketAddr {
        match ipv6 {
            true => (std::net::Ipv6Addr::UNSPECIFIED, port).into(),
            false => (std::net::Ipv4Addr::UNSPECIFIED, port).into(),
        }
    }

    fn other() -> UdpSocket {
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        other.set_read_timeout(Some(SOON)).unwrap();
        other
    }

    #[test]
    fn fr28_datagrams_go_to_whom_they_are_for_and_say_whose_they_are() {
        let guest = Guest::new();
        let (first, second) = (other(), other());
        for ipv6 in [false, true] {
            let link = guest
                .links
                .datagrams(socket(ipv6), any(ipv6, 0), Wanted::default())
                .unwrap();
            assert_eq!(guest.links.state(link), MADE | SPACE);
            let port = guest.links.here(link).unwrap().port();
            let mut room = [0; 100];
            assert_eq!(guest.links.receive(link, &mut room), Err(AGAIN));
            for (at, other) in [(1u8, &first), (2, &second)] {
                let to = other.local_addr().unwrap();
                guest.links.send(link, Some(to), &[at; 3]).unwrap();
                let (count, from) = other.recv_from(&mut room).unwrap();
                assert_eq!((&room[..count], from.port()), (&[at; 3][..], port));
                // An empty one is one too.
                other.send_to(&[], from).unwrap();
                other.send_to(&[at; 5], from).unwrap();
                for length in [0, 5] {
                    let (count, from) = guest.next(link, &mut room).unwrap();
                    assert_eq!(count, length);
                    assert_eq!(from.ip().to_canonical(), to.ip());
                    assert_eq!(from.port(), to.port());
                }
            }
            guest.links.close(link);
        }
    }

    #[test]
    fn fr28_a_socket_with_one_other_side_hears_it_alone_and_that_nobody_is_there() {
        const ECONNREFUSED: i32 = 111;
        let guest = Guest::new();
        let (peer, stranger) = (other(), other());
        let link = guest
            .links
            .datagrams(socket(false), any(false, 0), Wanted::default())
            .unwrap();
        (guest.links.peer(link, Some(peer.local_addr().unwrap()))).unwrap();
        let here = guest.links.here(link).unwrap();
        assert_eq!(here.ip().to_string(), "127.0.0.1");
        stranger.send_to(b"not for it", here).unwrap();
        guest.links.send(link, None, b"hello").unwrap();
        let mut room = [0; 100];
        assert_eq!(peer.recv_from(&mut room).unwrap(), (5, here));
        peer.send_to(b"answer", here).unwrap();
        let (count, from) = guest.next(link, &mut room).unwrap();
        assert_eq!(
            (&room[..count], from),
            (&b"answer"[..], peer.local_addr().unwrap())
        );

        drop(peer);
        guest.links.send(link, None, b"still there?").unwrap();
        assert_eq!(guest.next(link, &mut room), Err(ECONNREFUSED));

        // Anyone's again.
        guest.links.peer(link, None).unwrap();
        let port = guest.links.here(link).unwrap().port();
        stranger.send_to(b"for it", ("127.0.0.1", port)).unwrap();
        assert_eq!(guest.next(link, &mut room).unwrap().0, 6);
        guest.links.close(link);
    }

    #[test]
    fn fr28_a_taken_port_gives_another_and_a_datagram_too_long_is_refused() {
        const EMSGSIZE: i32 = 90;
        let guest = Guest::new();
        let taken = other();
        let port = taken.local_addr().unwrap().port();
        let all = UdpSocket::bind(("0.0.0.0", 0)).unwrap();
        let taken_everywhere = all.local_addr().unwrap().port();
        let link = (guest.links)
            .datagrams(
                socket(false),
                any(false, taken_everywhere),
                Wanted::default(),
            )
            .unwrap();
        assert_ne!(guest.links.here(link).unwrap().port(), taken_everywhere);
        guest.links.set(link, Setting::Whole(true));
        let long = vec![0; 65535];
        let to = SocketAddr::from(([127, 0, 0, 1], port));
        assert_eq!(guest.links.send(link, Some(to), &long), Err(EMSGSIZE));
        guest.links.close(link);
        let _ = all.into_raw_socket();
    }

    #[test]
    fn fr28_a_port_others_are_told_is_that_one_or_none() {
        const EADDRINUSE: i32 = 98;
        let guest = Guest::new();
        let exact = Wanted {
            exact: true,
            ..Default::default()
        };
        let link = (guest.links)
            .datagrams(socket(false), any(false, 0), exact)
            .unwrap();
        let here = guest.links.here(link).unwrap();
        let again = |wanted| guest.links.datagrams(socket(false), here, wanted);
        assert_eq!(again(exact), Err(EADDRINUSE));

        // Somebody sends first, to the port it has.
        let mut room = [0; 100];
        assert_eq!(guest.links.receive(link, &mut room), Err(AGAIN));
        let first = other();
        (first.send_to(b"hello", ("127.0.0.1", here.port()))).unwrap();
        assert_eq!(
            guest.next(link, &mut room).unwrap(),
            (5, first.local_addr().unwrap())
        );
        // It waits for more when the program closes it, and the port is free all the same.
        assert_eq!(guest.links.receive(link, &mut room), Err(AGAIN));
        guest.links.close(link);

        // Programs that say so have one together.
        let shared = Wanted {
            shared: true,
            ..exact
        };
        let links = [again(shared).unwrap(), again(shared).unwrap()];
        for link in links {
            assert_eq!(guest.links.here(link).unwrap().port(), here.port());
            guest.links.close(link);
        }
    }

    fn make() -> Option<Make<'static>> {
        let made = move |ipv6| Ok(socket(ipv6));
        Some(Make {
            now: Box::new(made),
            later: std::sync::Arc::new(move |ipv6, done: Done| done(made(ipv6))),
        })
    }

    /// What is sent to that address would reach the host's program.
    #[test]
    fn fr28_datagrams_to_a_port_the_host_has_at_an_address_of_its_network_are_not_the_guests() {
        const EADDRINUSE: i32 = 98;
        let guest = Guest::new();
        let exact = Wanted {
            exact: true,
            ..Default::default()
        };
        for ip in [own_address(), std::net::Ipv4Addr::UNSPECIFIED.into()] {
            let host = UdpSocket::bind((ip, 0)).unwrap();
            let port = host.local_addr().unwrap().port();
            for ipv6 in [false, true] {
                let at = any(ipv6, port);
                let taken = (guest.links).datagrams_with(socket(ipv6), at, exact, make);
                assert_eq!(taken, Err(EADDRINUSE), "{at} beside a program at {ip}");
                // One that only sends has another port, where its answers reach it.
                let link = (guest.links)
                    .datagrams(socket(ipv6), at, Wanted::default())
                    .unwrap();
                assert_ne!(guest.links.here(link).unwrap().port(), port);
                guest.links.close(link);
            }
        }
    }

    #[test]
    fn fr28_datagrams_to_a_port_the_host_has_at_localhost_alone_are_the_guests_everywhere_else() {
        let own = own_address();
        let guest = Guest::new();
        let exact = Wanted {
            exact: true,
            ..Default::default()
        };
        for ipv6 in [false, true] {
            let host = other();
            let port = host.local_addr().unwrap().port();
            let link = (guest.links)
                .datagrams_with(socket(ipv6), any(ipv6, port), exact, make)
                .unwrap();
            let mut room = [0; 100];
            assert_eq!(guest.links.receive(link, &mut room), Err(AGAIN));
            let sender = UdpSocket::bind((own, 0)).unwrap();
            let local = other();
            local.send_to(b"host", ("127.0.0.1", port)).unwrap();
            assert_eq!(host.recv_from(&mut room).unwrap().0, 4);
            sender.send_to(b"guest", (own, port)).unwrap();
            let (count, from) = guest.next(link, &mut room).unwrap();
            assert_eq!(&room[..count], b"guest");
            assert_eq!(from.port(), sender.local_addr().unwrap().port());
            // Nobody takes what is the guest's from it later.
            assert!(UdpSocket::bind((own, port)).is_err());
            // What is sent to everybody on the network is heard once.
            sender.set_broadcast(true).unwrap();
            let all = std::net::Ipv4Addr::BROADCAST;
            sender.send_to(b"all", (all, port)).unwrap();
            sender.send_to(b"one", (own, port)).unwrap();
            let mut heard = [(); 2].map(|()| {
                let (count, _) = guest.next(link, &mut room).unwrap();
                room[..count].to_vec()
            });
            heard.sort();
            assert_eq!(heard, [b"all".to_vec(), b"one".to_vec()]);
            guest.links.close(link);
        }
    }

    /// As discovery on the local network has it, where every program hears what is sent to all.
    #[test]
    fn fr28_a_port_that_is_shared_on_purpose_is_the_guests_beside_the_hosts() {
        use windows_sys::Win32::Networking::WinSock as winsock;
        let guest = Guest::new();
        let host = socket(false);
        let shares = 1u32;
        // SAFETY: a word of this function's, and a socket that is given away once.
        let host = unsafe {
            let level = winsock::SOL_SOCKET;
            let set = winsock::setsockopt(
                host,
                level,
                winsock::SO_REUSEADDR,
                (&raw const shares).cast(),
                4,
            );
            assert_eq!(set, 0);
            let mut at: winsock::SOCKADDR_IN = std::mem::zeroed();
            at.sin_family = winsock::AF_INET;
            let length = size_of_val(&at) as i32;
            assert_eq!(winsock::bind(host, (&raw const at).cast(), length), 0);
            <UdpSocket as std::os::windows::io::FromRawSocket>::from_raw_socket(host as _)
        };
        let port = host.local_addr().unwrap().port();
        let shared = Wanted {
            exact: true,
            shared: true,
            ..Default::default()
        };
        let link = (guest.links)
            .datagrams(socket(false), any(false, port), shared)
            .unwrap();
        assert_eq!(guest.links.here(link).unwrap().port(), port);
        guest.links.close(link);
    }
}

/// A connection to the proxy the guest's program sees, with the host's program that finds the
/// way on the other end of the pipe.
mod through {
    use super::*;
    use std::fs::File;
    use std::os::windows::io::{FromRawHandle, IntoRawHandle, IntoRawSocket, OwnedHandle};
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    };

    const HEAD: &[u8] = b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\n";

    /// The kernel's end of a pipe, and the program's.
    fn pipe(name: &str) -> (usize, File) {
        let name = format!(r"\\.\pipe\dsx-through-{name}-{}", std::process::id());
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name ends with a zero, and each handle is checked and owned.
        unsafe {
            let ours = CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                0,
                std::ptr::null(),
            );
            assert_ne!(ours, INVALID_HANDLE_VALUE);
            let ours = OwnedHandle::from_raw_handle(ours);
            let theirs = CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            assert_ne!(theirs, INVALID_HANDLE_VALUE);
            (
                ours.into_raw_handle() as usize,
                File::from_raw_handle(theirs),
            )
        }
    }

    /// The program is this one, whose sockets are the kernel's own already.
    fn own() -> Fetch {
        Box::new(|socket| Ok(Fetched::Own(socket)))
    }

    /// Reads the request's beginning, and says the socket and what the guest's program is told.
    fn answer(program: &mut File, socket: u64, told: &[u8]) -> Vec<u8> {
        let head = says(program, socket, told);
        // The kernel's side lets go of the pipe once it has the socket.
        assert_eq!(program.read(&mut [0]).unwrap_or(0), 0);
        head
    }

    fn says(program: &mut File, socket: u64, told: &[u8]) -> Vec<u8> {
        let mut length = [0; 4];
        program.read_exact(&mut length).unwrap();
        let mut head = vec![0; u32::from_le_bytes(length) as usize];
        program.read_exact(&mut head).unwrap();
        let length = (told.len() as u32).to_le_bytes();
        let said = [&socket.to_le_bytes()[..], &length, told].concat();
        program.write_all(&said).unwrap();
        head
    }

    #[test]
    fn fr28_a_request_to_the_proxy_goes_on_over_the_socket_the_host_found() {
        let guest = Guest::new();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let to = other.local_addr().unwrap();
        let (pipe, mut program) = pipe("found");
        let link = (guest.links).through(pipe, own()).unwrap();
        assert_eq!(guest.wait(link, MADE | ENDED) & (MADE | ENDED), MADE);
        let told = b"HTTP/1.1 200 Connection established\r\n\r\n";
        let host = std::thread::spawn(move || {
            let socket = TcpStream::connect(to).unwrap().into_raw_socket();
            answer(&mut program, socket, told)
        });
        // What follows the beginning goes to where the host found the way.
        guest.send(link, &[HEAD, b"hello"].concat());
        assert_eq!(host.join().unwrap(), HEAD);
        assert_eq!(guest.receive(link, told.len()), told);
        let (mut there, _) = other.accept().unwrap();
        there.set_read_timeout(Some(SOON)).unwrap();
        let mut came = [0; 5];
        there.read_exact(&mut came).unwrap();
        assert_eq!(&came, b"hello");
        there.write_all(b"world").unwrap();
        assert_eq!(guest.receive(link, 5), b"world");
        // The guest's program still sees its side as it connected to it.
        assert_eq!(guest.links.here(link), None);
        there.shutdown(Shutdown::Both).unwrap();
        assert_eq!(guest.receive(link, 1), []);
        guest.links.close(link);
    }

    /// Set for the run that has the connection, to where it goes.
    const HOLDS: &str = "DSX_TEST_HOLDS_CONNECTION";
    const HOLDER: &str = "through::the_program_of_another_process_that_has_the_connection";
    const SAYS: &str = "dsx-test-handle ";
    const LET_GO: &str = "dsx-test-let-go";

    /// The program that finds the way when it is another process: it says its handle, and closes that
    /// once it is told to.
    #[test]
    fn the_program_of_another_process_that_has_the_connection() {
        let Ok(to) = std::env::var(HOLDS) else {
            return;
        };
        let stream = TcpStream::connect(to).unwrap();
        println!(
            "\n{SAYS}{}",
            std::os::windows::io::AsRawSocket::as_raw_socket(&stream)
        );
        std::io::stdin().read_exact(&mut [0]).unwrap();
        drop(stream);
        println!("\n{LET_GO}");
        // The process goes on, as a guest's does.
        let _ = std::io::stdin().read(&mut [0]);
    }

    /// A process that has a connection to a server of this one's.
    struct Holder {
        process: std::process::Child,
        said: std::io::BufReader<std::process::ChildStdout>,
    }

    impl Holder {
        fn new(to: SocketAddr) -> Self {
            use std::process::{Command, Stdio};
            let mut process = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture", HOLDER])
                .env(HOLDS, to.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let said = std::io::BufReader::new(process.stdout.take().unwrap());
            Self { process, said }
        }

        /// What follows `what` on the line that begins with it.
        fn says(&mut self, what: &str) -> String {
            use std::io::BufRead;
            let mut line = String::new();
            loop {
                line.clear();
                assert_ne!(self.said.read_line(&mut line).unwrap(), 0, "it ended");
                if let Some(rest) = line.strip_prefix(what) {
                    return rest.trim().to_owned();
                }
            }
        }

        /// It closes its handle, and has when this returns.
        fn lets_go(&mut self) {
            self.process
                .stdin
                .as_mut()
                .unwrap()
                .write_all(&[0])
                .unwrap();
            self.says(LET_GO);
        }
    }

    impl Drop for Holder {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    /// A connection that another process found the way of. What goes over it once that process closed its
    /// last handle, `before` this side reads the connection or while it does and nothing comes.
    fn goes_on_when_the_other_lets_go(before: bool) {
        use std::os::windows::io::AsRawHandle;
        use std::sync::{Arc, Mutex};
        use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let guest = Guest::new();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut holder = Holder::new(other.local_addr().unwrap());
        let (mut there, _) = other.accept().unwrap();
        there.set_read_timeout(Some(SOON)).unwrap();
        let theirs: u64 = holder.says(SAYS).parse().unwrap();
        let holder = Arc::new(Mutex::new(holder));
        let (pipe, mut program) = pipe(if before { "before" } else { "after" });
        let fetch: Fetch = Box::new({
            let holder = holder.clone();
            move |socket| {
                let mut holder = holder.lock().unwrap();
                let mut made = std::ptr::null_mut();
                // SAFETY: a process that is kept, a number of its own, and room for a handle.
                let done = unsafe {
                    DuplicateHandle(
                        holder.process.as_raw_handle(),
                        socket as _,
                        GetCurrentProcess(),
                        &mut made,
                        0,
                        0,
                        DUPLICATE_SAME_ACCESS,
                    )
                };
                assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
                if before {
                    holder.lets_go();
                }
                Ok(Fetched::Own(made as usize))
            }
        });
        let link = guest.links.through(pipe, fetch).unwrap();
        let told = b"HTTP/1.1 200 Connection established\r\n\r\n";
        let host = std::thread::spawn(move || answer(&mut program, theirs, told));
        guest.send(link, HEAD);
        // This side lets go of the pipe once it reads the connection.
        host.join().unwrap();
        assert_eq!(guest.receive(link, told.len()), told);
        if !before {
            holder.lock().unwrap().lets_go();
        }
        std::thread::sleep(Duration::from_millis(200));
        let state = guest.links.state(link);
        assert_eq!(state & ENDED, 0, "error {}", guest.links.error(link));
        there.write_all(b"world").unwrap();
        assert_eq!(guest.receive(link, 5), b"world");
        guest.send(link, b"hello");
        let mut came = [0; 5];
        there.read_exact(&mut came).unwrap();
        assert_eq!(&came, b"hello");
        guest.links.close(link);
    }

    #[test]
    fn fr28_a_connection_goes_on_whose_other_process_let_go_of_it_before_it_was_read() {
        goes_on_when_the_other_lets_go(true);
    }

    #[test]
    fn fr28_a_connection_goes_on_whose_other_process_lets_go_of_it_while_it_is_read() {
        goes_on_when_the_other_lets_go(false);
    }

    /// A socket that the program has too: it hears that it is to let go, and the kernel does nothing
    /// with the socket before it did.
    #[test]
    fn nfr5_a_socket_of_the_way_is_used_once_the_program_let_go_of_it() {
        let guest = Guest::new();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let to = other.local_addr().unwrap();
        let (pipe, mut program) = pipe("shared");
        let (let_go, lets_go) = std::sync::mpsc::channel();
        let fetch: Fetch = Box::new(move |socket| {
            Ok(Fetched::Shared(Box::new(move || {
                lets_go.try_recv().map_err(std::io::Error::other)?;
                Ok(socket)
            })))
        });
        let link = guest.links.through(pipe, fetch).unwrap();
        let told = b"HTTP/1.1 200 Connection established\r\n\r\n";
        let host = std::thread::spawn(move || {
            let socket = TcpStream::connect(to).unwrap().into_raw_socket();
            says(&mut program, socket, told);
            assert_eq!(program.read(&mut [0]).unwrap(), 1);
            let_go.send(()).unwrap();
            drop(program);
        });
        guest.send(link, &[HEAD, b"hello"].concat());
        assert_eq!(guest.receive(link, told.len()), told);
        host.join().unwrap();
        let (mut there, _) = other.accept().unwrap();
        there.set_read_timeout(Some(SOON)).unwrap();
        let mut five = [0; 5];
        there.read_exact(&mut five).unwrap();
        assert_eq!(&five, b"hello");
        guest.links.close(link);
    }

    #[test]
    fn fr28_where_the_host_finds_no_way_the_program_is_told_why_and_the_connection_ends() {
        let guest = Guest::new();
        let (pipe, mut program) = pipe("none");
        let link = (guest.links).through(pipe, own()).unwrap();
        let told = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
        let host = std::thread::spawn(move || answer(&mut program, 0, told));
        guest.send(link, HEAD);
        assert_eq!(host.join().unwrap(), HEAD);
        assert_eq!(guest.receive(link, told.len() + 1), told);
        assert_ne!(guest.wait(link, ENDED) & ENDED, 0);
        guest.links.close(link);
    }

    #[test]
    fn fr28_a_program_that_goes_before_the_way_is_found_holds_up_nobody() {
        let guest = Guest::new();
        let (pipe, mut program) = pipe("gone");
        let link = (guest.links).through(pipe, own()).unwrap();
        guest.send(link, &HEAD[..10]);
        guest.links.close(link);
        // The host's program sees the end of the pipe.
        assert_eq!(program.read(&mut [0; 4]).unwrap_or(0), 0);
    }
}
