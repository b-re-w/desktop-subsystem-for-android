//! Sockets of the host's for what the guest forwards for others, as for a container: a guest process
//! makes each one whenever it can, and the kernel does not wait for it.
#![cfg(any(windows, unix))]

use dsx_kernel::apart::{Done, Later};
use dsx_kernel::datagrams::AGAIN;
use dsx_kernel::echoes::{Asker, Request, OPTIONS};
use dsx_kernel::guard::{Guard, Own, REFUSED};
use dsx_kernel::links::{Links, BROKEN, BYTES, ENDED, MADE, SPACE};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(10);

/// A socket as a guest process makes one.
#[cfg(windows)]
fn socket(datagrams: bool) -> usize {
    use windows_sys::Win32::Networking::WinSock::{
        WSASocketW, AF_INET, INVALID_SOCKET, SOCK_DGRAM, SOCK_STREAM, WSA_FLAG_NO_HANDLE_INHERIT,
        WSA_FLAG_OVERLAPPED,
    };
    let kind = if datagrams { SOCK_DGRAM } else { SOCK_STREAM };
    let flags = WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT;
    // SAFETY: the call takes values only.
    let socket = unsafe { WSASocketW(AF_INET.into(), kind, 0, std::ptr::null(), 0, flags) };
    assert_ne!(socket, INVALID_SOCKET);
    socket
}

/// A socket as a guest process makes one.
#[cfg(unix)]
fn socket(datagrams: bool) -> usize {
    let kind = if datagrams {
        libc::SOCK_DGRAM
    } else {
        libc::SOCK_STREAM
    };
    // SAFETY: the call takes values only.
    let socket = unsafe { libc::socket(libc::AF_INET, kind, 0) };
    assert_ne!(socket, -1);
    socket as usize
}

/// Whoever sends an echo request finds nobody to send it.
fn nobody() -> Result<Box<dyn Asker>, i32> {
    Err(101)
}

struct Guest {
    links: Links,
    raised: Receiver<()>,
    /// What was asked of the process, which answers when the test does.
    asked: Receiver<(bool, Done)>,
    later: Later,
}

impl Guest {
    fn new() -> Self {
        // It has this process ready for sockets.
        drop(TcpListener::bind("127.0.0.1:0").unwrap());
        let (raise, raised) = channel();
        let raise = Mutex::new(raise);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        });
        let (ask, asked) = channel();
        let ask = Mutex::new(ask);
        let later: Later = Arc::new(move |ipv6, done| {
            let _ = ask.lock().unwrap().send((ipv6, done));
        });
        Self {
            links,
            raised,
            asked,
            later,
        }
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

    /// The process answers what it was asked for first.
    fn answer(&self, made: std::io::Result<usize>) {
        let (ipv6, done) = self.asked.try_recv().expect("no process was asked");
        assert!(!ipv6);
        done(made);
    }
}

#[test]
fn l_fr21_a_connection_forwarded_for_a_container_is_made_once_a_process_gave_a_socket() {
    let guest = Guest::new();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let to = server.local_addr().unwrap();
    let link = guest.links.connect_later(to, &guest.later).unwrap();
    assert_eq!(guest.links.state(link) & (MADE | ENDED | BROKEN), 0);
    guest.answer(Ok(socket(false)));
    assert_eq!(guest.wait(link, MADE | ENDED) & (MADE | ENDED), MADE);
    let (mut other, _) = server.accept().unwrap();
    let (at, room) = guest.links.space(link);
    assert!(room >= 5);
    // SAFETY: the room is this side's until it says `sent`.
    unsafe { std::ptr::copy_nonoverlapping(b"hello".as_ptr(), at, 5) };
    guest.links.sent(link, 5);
    let mut came = [0; 5];
    other.read_exact(&mut came).unwrap();
    assert_eq!(&came, b"hello");
    other.write_all(b"you too").unwrap();
    guest.wait(link, BYTES);
    guest.links.close(link);
}

#[test]
fn l_fr21_a_forwarded_connection_says_why_there_is_none() {
    const ECONNREFUSED: i32 = 111;
    let guest = Guest::new();
    let holder = TcpListener::bind("127.0.0.1:0").unwrap();
    let to = holder.local_addr().unwrap();
    // No process: nobody was asked, and nobody refused.
    let link = guest.links.connect_later(to, &guest.later).unwrap();
    guest.answer(Err(ErrorKind::NotFound.into()));
    assert_eq!(guest.wait(link, MADE | ENDED) & MADE, 0);
    assert_eq!(guest.links.error(link), 0);
    guest.links.close(link);
    // Nobody there.
    drop(holder);
    let link = guest.links.connect_later(to, &guest.later).unwrap();
    guest.answer(Ok(socket(false)));
    assert_eq!(guest.wait(link, MADE | ENDED) & MADE, 0);
    assert_eq!(guest.links.error(link), ECONNREFUSED);
    guest.links.close(link);
}

#[test]
fn l_fr21_a_forwarded_socket_that_is_closed_first_is_never_made() {
    let guest = Guest::new();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let to = server.local_addr().unwrap();
    let link = guest.links.connect_later(to, &guest.later).unwrap();
    guest.links.close(link);
    guest.answer(Ok(socket(false)));
    assert_eq!(guest.links.state(link), ENDED | BROKEN);
    let nobody = server.accept().unwrap_err();
    assert_eq!(nobody.kind(), ErrorKind::WouldBlock);

    let link = guest.links.datagrams_later(false, &guest.later);
    guest.links.close(link);
    guest.answer(Ok(socket(true)));
    assert_eq!(guest.links.state(link), ENDED | BROKEN);
    // Also when the kernel is gone by then.
    guest.links.datagrams_later(false, &guest.later);
    let Guest { links, asked, .. } = guest;
    drop(links);
    let (_, done) = asked.try_recv().unwrap();
    done(Ok(socket(true)));
}

#[test]
fn l_fr21_datagrams_forwarded_for_a_container_have_one_socket_for_everybody() {
    let guest = Guest::new();
    let link = guest.links.datagrams_later(false, &guest.later);
    assert_eq!(guest.links.state(link), 0);
    guest.answer(Ok(socket(true)));
    guest.wait(link, SPACE);
    let mut came = [0; 64];
    assert_eq!(guest.links.receive(link, &mut came), Err(AGAIN));
    let mut port = None;
    for _ in 0..2 {
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        other.set_read_timeout(Some(SOON)).unwrap();
        let at = other.local_addr().unwrap();
        guest.links.send(link, Some(at), b"who").unwrap();
        let (length, from) = other.recv_from(&mut came).unwrap();
        assert_eq!(&came[..length], b"who");
        assert_eq!(*port.get_or_insert(from.port()), from.port());
        other.send_to(b"me", from).unwrap();
        let (length, whose) = loop {
            match guest.links.receive(link, &mut came) {
                Err(AGAIN) => guest.raised.recv_timeout(SOON).expect("nobody was told"),
                said => break said.unwrap(),
            }
        };
        assert_eq!((&came[..length], whose), (&b"me"[..], at));
    }
    guest.links.close(link);

    let link = guest.links.datagrams_later(false, &guest.later);
    guest.answer(Err(ErrorKind::NotFound.into()));
    assert_eq!(guest.wait(link, SPACE | ENDED), ENDED | BROKEN);
}

#[test]
fn l_fr21_the_hosts_own_services_stay_closed_to_what_is_forwarded() {
    let mut guest = Guest::new();
    let own = Own::new(|| Ok(vec![Ipv4Addr::new(192, 168, 1, 20).into()]));
    guest.links = guest.links.with_guard(Guard::new(Arc::new(own)));
    for host in ["127.0.0.1:80", "192.168.1.20:445"] {
        let host: SocketAddr = host.parse().unwrap();
        assert_eq!(guest.links.connect_later(host, &guest.later), Err(REFUSED));
        assert!(guest.asked.try_recv().is_err(), "a process was asked");
    }
    let link = guest.links.datagrams_later(false, &guest.later);
    guest.answer(Ok(socket(true)));
    guest.wait(link, SPACE);
    let host = "192.168.1.20:445".parse().unwrap();
    assert_eq!(guest.links.send(link, Some(host), b"who"), Err(REFUSED));
}

/// A host that keeps connections from itself without a word has them refused here at once, but for
/// those to where the guest listens itself, which are for the host to decide.
#[test]
fn l_fr21_a_connection_to_the_host_itself_is_refused_at_once() {
    let own =
        || -> std::io::Result<Vec<IpAddr>> { Ok(vec![Ipv4Addr::new(192, 168, 1, 20).into()]) };
    let mut guest = Guest::new();
    guest.links = guest
        .links
        .with_connection_guard(Guard::new(Arc::new(Own::new(own))));
    let listener = guest
        .links
        .bind(socket(false), "127.0.0.1:0".parse().unwrap(), false)
        .unwrap();
    let here = guest.links.here(listener).unwrap();
    for host in ["127.0.0.1:80", "192.168.1.20:445", "[::1]:80"] {
        let host: SocketAddr = host.parse().unwrap();
        let said = guest.links.connect_later(host, &guest.later);
        assert_eq!(said, Err(REFUSED), "{host}");
    }
    let to_itself = || guest.links.connect_later(here, &guest.later);
    // It has the port, and does not listen yet.
    assert_eq!(to_itself(), Err(REFUSED));
    let next = (guest.links.takes_sockets_for_listens()).then(|| socket(false));
    guest.links.listen(listener, next, 1).unwrap();
    assert!(to_itself().is_ok());
    // Another computer's program is nobody's to keep.
    let other = "192.0.2.1:80".parse().unwrap();
    assert!(guest.links.connect_later(other, &guest.later).is_ok());
}

/// A host that keeps connections and datagrams from itself does not keep echo requests: those are
/// refused here, whoever's they are.
#[test]
fn l_fr21_no_echo_request_goes_to_the_host_itself() {
    let own = || -> std::io::Result<Vec<IpAddr>> {
        Ok(vec![
            Ipv4Addr::new(192, 168, 1, 20).into(),
            "2001:db8::20".parse().unwrap(),
        ])
    };
    let mut guest = Guest::new();
    guest.links = guest
        .links
        .with_echo_guard(Guard::new(Arc::new(Own::new(own))));
    let send = |to: &str| {
        let to: IpAddr = to.parse().unwrap();
        let request = Request {
            to: (to, 0).into(),
            sequence: 1,
            hops: 64,
            tos: 0,
            whole: false,
            options: [0; OPTIONS],
            options_length: 0,
            room: 212_992,
        };
        let link = guest.links.echoes_later(to.is_ipv6(), &guest.later);
        let said = guest.links.echo(link, &request, b"who", &mut nobody);
        guest.links.close(link);
        said
    };
    for host in ["127.0.0.1", "192.168.1.20", "::1", "2001:db8::20"] {
        assert_eq!(send(host), Err(REFUSED), "{host}");
    }
    // Another computer's is only not there yet: no process made what sends it.
    for other in ["192.0.2.1", "2001:db8::21"] {
        assert_ne!(send(other), Err(REFUSED), "{other}");
    }
    // What this process does not keep is for the host to refuse.
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let to = server.local_addr().unwrap();
    assert!(guest.links.connect_later(to, &guest.later).is_ok());
}
