//! Programs of the host reach a listener inside the host's container over the host's own
//! addresses, with no rule of the computer's and no administrator, when the socket that listens
//! was made outside the container and handed in.
//!
//! Windows drops what comes over 127.0.0.1 and ::1 from a program outside a container to a socket
//! of one inside, and knows whose a socket is by the program that made it. That is known from
//! research, and no document of Windows' promises it, so these tests are what shows it, for the
//! socket and for all of the way that a guest's server has ([`dsx_process::localhost`]). They also
//! look at what the program inside gains by such a listener, which must be nothing: it still reaches
//! no program of the host.
//!
//! A socket for datagrams handed in so is heard on too, and does give the program inside something:
//! what it sends to a program of the host is taken. So the one that a guest's server has at the
//! host's localhost stays outside, with whoever carries what comes to it and what is answered.
//!
//! What the program inside makes itself stays as it was. It keeps the port on every address, for
//! other computers, and the host's firewall is asked nothing about the program outside, which
//! listens on the host's own addresses alone.
#![cfg(windows)]

use dsx_kernel::apart::{Done, Make};
use dsx_kernel::datagrams::{Wanted, AGAIN};
use dsx_kernel::links::{Links, BYTES, SPACE};
use dsx_kernel::listens::{AtLocalhost, Told};
use dsx_kernel::localhost::{Every, Head, Localhost, Rules, Way};
use dsx_process::contain::{Contained, Container};
use dsx_process::localhost::{opens, Listeners};
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::windows::io::{AsRawSocket, FromRawHandle, FromRawSocket};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::{
    bind, connect, listen, sendto, setsockopt, shutdown, AcceptEx, WSADuplicateSocketW, WSAIoctl,
    WSASocketW, AF_INET, AF_INET6, FROM_PROTOCOL_INFO, IN6_ADDR, IN6_ADDR_0, INVALID_SOCKET,
    IN_ADDR, IN_ADDR_0, IPPROTO_IPV6, IPV6_V6ONLY, LPFN_DISCONNECTEX, SD_BOTH, SD_SEND,
    SIO_GET_EXTENSION_FUNCTION_POINTER, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_STORAGE,
    SOCKET, SOCK_DGRAM, SOCK_STREAM, SOL_SOCKET, SO_UPDATE_ACCEPT_CONTEXT, TF_REUSE_SOCKET,
    WSAID_DISCONNECTEX, WSAPROTOCOL_INFOW, WSA_FLAG_OVERLAPPED,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

const STREAMS: &str = "x_fr7_a_listener_handed_into_the_container_is_reached_over_loopback";
const DATAGRAMS: &str = "x_fr7_a_datagram_socket_handed_into_the_container_reaches_the_host";
const DATAGRAM_SERVERS: &str =
    "x_fr7_the_guests_servers_for_datagrams_are_reached_at_the_hosts_localhost";
const SERVERS: &str = "x_fr7_the_guests_servers_are_reached_at_the_hosts_localhost";
/// Set for the runs inside the container, to the port of a program of the host's. Each test has
/// its own, as both may run at once.
const STREAMS_INSIDE: &str = "DSX_TEST_HANDED_STREAMS";
const DATAGRAMS_INSIDE: &str = "DSX_TEST_HANDED_DATAGRAMS";
const SERVERS_INSIDE: &str = "DSX_TEST_HANDED_SERVERS";
const DATAGRAM_SERVERS_INSIDE: &str = "DSX_TEST_HANDED_DATAGRAM_SERVERS";
/// What the run inside writes before the ports it has.
const PORTS: &str = "dsx-test-ports";
/// What goes each way.
const ASKED: &[u8] = b"outside";
const ANSWERED: &[u8] = b"inside";
/// How long something is given to come before it counts as dropped: Windows says nothing of what
/// it drops over these addresses.
const DROPPED: Duration = Duration::from_secs(5);
/// How long what must come is given.
const COMES: Duration = Duration::from_secs(60);

/// A run of this program inside a container, which is taken away when this goes.
struct Inside {
    name: String,
    container: Container,
    run: Contained,
    to: File,
    said: BufReader<File>,
}

impl Inside {
    fn start(what: &str, test: &str, variable: &str, host_port: u16) -> Self {
        let name = format!("dsx.test.handed.{what}.{}", std::process::id());
        let program = std::env::current_exe().unwrap();
        let container = Container::open(&name).unwrap();
        container.admit(program.parent().unwrap()).unwrap();
        std::env::set_var(variable, host_port.to_string());
        let (input, to) = pipe();
        let (said, output) = pipe();
        let run = container
            .start_into(&program, &["--exact", test, "--nocapture"], &input, &output)
            .unwrap();
        Self {
            name,
            container,
            run,
            to,
            said: BufReader::new(said),
        }
    }

    /// The ports the run inside has, which it says before it waits for anything.
    fn ports(&mut self) -> Vec<u16> {
        let mut line = String::new();
        loop {
            line.clear();
            let read = self.said.read_line(&mut line).unwrap();
            assert_ne!(read, 0, "the run inside said no ports");
            // The test harness inside writes the test's name before it, on the same line.
            if let Some((_, ports)) = line.split_once(PORTS) {
                return (ports.split_whitespace())
                    .map(|port| port.parse().unwrap())
                    .collect();
            }
            // Why it failed, if it did.
            eprint!("inside: {line}");
        }
    }

    /// Where the two ports are that the run inside says first, of IPv4 and of IPv6.
    fn places(&mut self) -> [SocketAddr; 2] {
        let [v4, v6] = self.ports()[..] else {
            panic!("the run inside has two ports");
        };
        [at(Ipv4Addr::LOCALHOST, v4), at(Ipv6Addr::LOCALHOST, v6)]
    }

    /// Hands `socket` in, and has no more of it here.
    fn hand(&mut self, socket: impl AsRawSocket) {
        // SAFETY: zeros are a description of nothing, which the call writes.
        let mut about: WSAPROTOCOL_INFOW = unsafe { std::mem::zeroed() };
        // SAFETY: an open socket, a process that is kept, and room for what is written.
        let error = unsafe {
            WSADuplicateSocketW(socket.as_raw_socket() as SOCKET, self.run.id(), &mut about)
        };
        assert_eq!(error, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: the bytes of a plain structure the host filled, all of which were zeros before.
        let bytes = unsafe {
            std::slice::from_raw_parts((&raw const about).cast::<u8>(), size_of_val(&about))
        };
        self.to.write_all(bytes).unwrap();
        // It is this side's to close once the other side has opened it.
        self.next();
    }

    /// Waits until the run inside has done one more thing.
    fn next(&mut self) {
        assert!(self.ports().is_empty());
    }

    /// Lets the run inside go on.
    fn go(&mut self) {
        self.to.write_all(&[0]).unwrap();
    }

    /// Waits for the run inside to end well.
    fn end(mut self) {
        let mut rest = String::new();
        self.said.read_to_string(&mut rest).unwrap();
        let ended = self.run.wait().unwrap();
        assert_eq!(ended, 0, "the run inside the container failed:\n{rest}");
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        // A test that failed leaves the run inside waiting.
        let _ = self.run.end();
        let _ = self.run.wait();
        let program = std::env::current_exe().unwrap();
        let _ = self.container.dismiss(program.parent().unwrap());
        let _ = Container::remove(&self.name);
    }
}

#[test]
fn x_fr7_a_listener_handed_into_the_container_is_reached_over_loopback() {
    if let Ok(port) = std::env::var(STREAMS_INSIDE) {
        return streams_inside(port.parse().unwrap());
    }
    let host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    host.set_nonblocking(true).unwrap();
    let host_port = host.local_addr().unwrap().port();
    let mut inside = Inside::start("streams", STREAMS, STREAMS_INSIDE, host_port);
    // What the run inside listens on by itself is not reached: no rule of this computer lets the
    // rest of this test through.
    for to in inside.places() {
        let reached = TcpStream::connect_timeout(&to, DROPPED);
        assert!(reached.is_err(), "{to} was reached with nothing handed in");
    }

    // A port that a program of the host has is known at once.
    let taken = TcpListener::bind(host.local_addr().unwrap()).unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::AddrInUse);

    // One for each kind of address, and one of IPv6 that is for IPv4 as well.
    let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let v6 = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
    let (both, port) = listener_for_both();
    let places = [
        v4.local_addr().unwrap(),
        v6.local_addr().unwrap(),
        at(Ipv4Addr::LOCALHOST, port),
    ];
    for listener in [v4, v6, both] {
        inside.hand(listener);
    }
    for to in places {
        let mut reached = TcpStream::connect_timeout(&to, COMES)
            .unwrap_or_else(|why| panic!("{to} in the container was not reached: {why}"));
        reached.set_read_timeout(Some(COMES)).unwrap();
        reached.write_all(ASKED).unwrap();
        let mut answer = [0; ANSWERED.len()];
        reached.read_exact(&mut answer).unwrap();
        assert_eq!(answer, ANSWERED, "what {to} answered");
        // This side ends first, so the run inside may use its socket again at once.
        drop(reached);
        inside.next();
    }

    // The run inside has closed what was handed in: the ports are free, and nobody listens.
    for to in places {
        drop(TcpListener::bind(to).unwrap_or_else(|why| panic!("{to} is not free: {why}")));
    }
    inside.go();
    inside.end();
    let nobody = host.accept().map(|_| ()).unwrap_err();
    assert_eq!(
        nobody.kind(),
        ErrorKind::WouldBlock,
        "the host's program was reached from inside"
    );
}

/// Listens on every address, says where, and answers over what is handed in.
fn streams_inside(host_port: u16) {
    let v4 = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let v6 = TcpListener::bind((Ipv6Addr::UNSPECIFIED, 0)).unwrap();
    let port = |listener: &TcpListener| listener.local_addr().unwrap().port();
    say(&[port(&v4), port(&v6)]);
    let handed: Vec<_> = (0..3)
        .map(|_| {
            // SAFETY: the socket was just opened here, and nothing else owns it.
            let listener = unsafe { TcpListener::from_raw_socket(handed_in() as _) };
            // The port is this program's on every other address too, as it is without the other.
            let own = TcpListener::bind(everywhere(listener.local_addr().unwrap())).unwrap();
            say(&[]);
            (listener, own)
        })
        .collect();
    for (listener, own) in handed {
        let mut came = accept(&listener);
        let mut asked = [0; ASKED.len()];
        came.read_exact(&mut asked).unwrap();
        assert_eq!(asked, ASKED);
        came.write_all(ANSWERED).unwrap();
        assert_eq!(came.read(&mut asked).unwrap(), 0, "the other side ended");
        // Neither what listens nor what came is a way to a program of the host.
        let host = at(Ipv4Addr::LOCALHOST, host_port);
        assert!(!connects(listener.as_raw_socket() as SOCKET, host));
        if let Some(again) = disconnected(&came) {
            assert!(!connects(again, host));
        }
        drop((came, listener, own));
        say(&[]);
    }
    wait_to_go();
}

/// The way of the product: the process that started the container makes the listeners, and the
/// kernel's side inside has them beside the guest's own.
#[test]
fn x_fr7_the_guests_servers_are_reached_at_the_hosts_localhost() {
    if let Ok(port) = std::env::var(SERVERS_INSIDE) {
        return servers_inside(port.parse().unwrap());
    }
    let host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    host.set_nonblocking(true).unwrap();
    let host_port = host.local_addr().unwrap().port();
    let mut inside = Inside::start("servers", SERVERS, SERVERS_INSIDE, host_port);
    let listeners = Listeners::start(&inside.container).unwrap();
    // A program of the host that has a port at every address. It does not listen, or the host's
    // firewall would ask the user about this one.
    let everywhere = stream(false);
    // SAFETY: just made, and owned by what is made of it.
    let everywhere = unsafe { TcpListener::from_raw_socket(everywhere as _) };
    let (place, length) = address(at(Ipv4Addr::UNSPECIFIED, 0));
    // SAFETY: an open socket, and an address as long as is said.
    let bound = unsafe {
        let socket = everywhere.as_raw_socket() as SOCKET;
        bind(socket, (&raw const place).cast(), length)
    };
    assert_eq!(bound, 0, "{}", std::io::Error::last_os_error());
    let port = everywhere.local_addr().unwrap().port();
    inside.to.write_all(&port.to_le_bytes()).unwrap();

    // Every address of IPv4, every one of both kinds, and localhost alone of each kind.
    let [v4, both, v4_alone, v6_alone, raw] = inside.ports()[..] else {
        panic!("the run inside has five ports");
    };
    let raw = at(Ipv4Addr::LOCALHOST, raw);
    let refused = TcpStream::connect_timeout(&raw, COMES);
    assert!(refused.is_err(), "{raw} was reached before it listens");
    inside.go();
    inside.next();
    // The run inside waits for this one, to look at what it has then.
    drop(TcpStream::connect_timeout(&raw, COMES).unwrap());
    inside.next();
    // The guest's servers listen from here on.
    inside.next();
    let places = [
        at(Ipv4Addr::LOCALHOST, v4),
        at(Ipv4Addr::LOCALHOST, both),
        at(Ipv6Addr::LOCALHOST, both),
        at(Ipv4Addr::LOCALHOST, v4_alone),
        at(Ipv6Addr::LOCALHOST, v6_alone),
    ];
    // Twice each: whoever comes next has a listener too.
    let twice =
        (1..=2).flat_map(|turn| (1..).zip(places).map(move |(which, to)| (turn, which, to)));
    for (turn, which, to) in twice {
        let mut reached = TcpStream::connect_timeout(&to, COMES).unwrap_or_else(|why| {
            panic!("{to}, place {which} of 5, was not reached in turn {turn} of 2: {why}")
        });
        reached.set_read_timeout(Some(COMES)).unwrap();
        let mut answer = [0; ANSWERED.len()];
        reached.read_exact(&mut answer).unwrap();
        assert_eq!(answer, ANSWERED, "what {to} answered");
        drop(reached);
        inside.next();
    }
    // The run inside closed its places: nobody listens there, and the ports are free.
    inside.go();
    inside.next();
    let left: Vec<_> = (places.into_iter())
        .filter_map(|to| Some((to, TcpListener::bind(to).err()?)))
        .collect();
    assert!(left.is_empty(), "not free: {left:?}");
    // It is ended with a place open, as when the kernel's process is. The place has a port that was
    // looked at above, so it waits for that.
    inside.go();
    let [left] = inside.ports()[..] else {
        panic!("the run inside has one more port");
    };
    let left = at(Ipv4Addr::LOCALHOST, left);
    drop(TcpStream::connect_timeout(&left, COMES).unwrap());
    inside.run.end().unwrap();
    inside.run.wait().unwrap();
    drop(TcpListener::bind(left).unwrap_or_else(|why| panic!("{left} is not free: {why}")));
    drop(listeners);
    let nobody = host.accept().map(|_| ()).unwrap_err();
    assert_eq!(
        nobody.kind(),
        ErrorKind::WouldBlock,
        "the host's program was reached from inside"
    );
}

/// Has the kernel's side of servers that listen, and answers whoever comes to them. It starts this
/// program once more, as the kernel's process starts a guest's: that run has no port of the host's
/// and only waits.
fn servers_inside(host_port: u16) {
    if host_port == 0 {
        std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
        return;
    }
    let mut port = [0; 2];
    std::io::stdin().read_exact(&mut port).unwrap();
    let everywhere_port = u16::from_le_bytes(port);
    // What is left as this process ends is never closed.
    let links = Box::leak(Box::new({
        let (raise, raised) = std::sync::mpsc::channel();
        let raise = std::sync::Mutex::new(raise);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        });
        let (tell, told) = std::sync::mpsc::channel();
        let tell = std::sync::Mutex::new(tell);
        let links = links.with_listening(Told::new(move |all| {
            let _ = tell.lock().unwrap().send(all);
        }));
        let localhost = Localhost::new(Rules::new(Arc::new(Every)), opens());
        (links.with_localhost(Some(localhost)), raised, told)
    }));
    let (links, raised, told) = (&links.0, &links.1, &links.2);
    let until = |link: u64, states: u64| {
        while links.state(link) & states == 0 {
            raised.recv_timeout(COMES).expect("nobody was told");
            while links.news(&mut [0; 8]) > 0 {}
        }
    };
    // As the kernel does for a socket of the guest's that listens.
    let place = |to: SocketAddr| {
        let make = || {
            let made = |ipv6| Ok(stream(ipv6));
            Some(Make {
                now: Box::new(made),
                later: Arc::new(move |ipv6, done: Done| done(made(ipv6))),
            })
        };
        let bound = links.bind_ruled(to, false, make);
        let place = bound
            .expect("a rule says of it")
            .unwrap_or_else(|error| panic!("{to}: {error}"));
        links.listens_for(place, 0);
        (links.listen(place, None, 8)).unwrap_or_else(|error| panic!("{to}: {error}"));
        let all = told.try_iter().last().expect("it was told of");
        let of_it = all.iter().find(|it| it.port == to.port()).unwrap();
        (place, of_it.localhost)
    };
    // Ports that nobody has: the guest's kernel chooses them before the host hears of them.
    let ports = [(); 5].map(|()| {
        let free = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        free.local_addr().unwrap().port()
    });

    // What is made outside is no way out.
    let outside = opens();
    let raw = at(Ipv4Addr::LOCALHOST, ports[4]);
    let raw_again = at(Ipv6Addr::LOCALHOST, ports[4]);
    say(&ports);
    wait_to_go();
    let socket = outside.open(raw, false).unwrap();
    // SAFETY: the socket was just opened here, and nothing else owns it.
    let listener = unsafe { TcpListener::from_raw_socket(socket as _) };
    assert_eq!(listener.local_addr().unwrap(), raw);
    // Once the other side has answered another request it has closed its own, so that the port is
    // free when this one is closed.
    let again = outside.open(raw_again, false).unwrap();
    // SAFETY: the socket was just opened here, and nothing else owns it.
    drop(unsafe { TcpListener::from_raw_socket(again as _) });
    let alone = handles_of(stream(false));
    assert_eq!(
        handles_of(socket),
        alone,
        "somebody else has the listener too"
    );
    // Nor has a program that is started while it listens, which would keep the port.
    let mut started = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", SERVERS])
        .env(SERVERS_INSIDE, "0")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    assert_eq!(
        handles_of(socket),
        alone,
        "a program that was started has the listener too"
    );
    drop(started.stdin.take());
    assert!(started.wait().unwrap().success());
    say(&[]);
    let mut came = accept(&listener);
    assert_eq!(came.read(&mut [0; 1]).unwrap(), 0, "the other side ended");
    let host = at(Ipv4Addr::LOCALHOST, host_port);
    assert!(!connects(socket, host));
    // SAFETY: an open socket.
    unsafe { shutdown(socket, SD_BOTH) };
    assert!(!connects(socket, host));
    if let Some(again) = disconnected(&came) {
        assert!(!connects(again, host));
    }
    drop((came, listener));
    say(&[]);

    // A port that a program of the host has, at localhost or at every address, is that program's, and
    // the guest's server listens all the same.
    for port in [host_port, everywhere_port] {
        let (place, localhost) = place(at(Ipv4Addr::LOCALHOST, port));
        assert_eq!(localhost, AtLocalhost::Taken(port));
        links.close(place);
    }
    // The process outside lets go of its own handle of each listener when this one may wait for
    // somebody to come already. Nobody comes, and the guest's kernel is told of nobody.
    for _ in 0..20 {
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let to = free.local_addr().unwrap();
        drop(free);
        let (place, localhost) = place(to);
        assert_eq!(localhost, AtLocalhost::At(to.port()));
        std::thread::sleep(Duration::from_millis(100));
        let came = links.accept(place, None).map(|(_, whose)| whose);
        assert_eq!(came, Err(AGAIN), "{to}, where nobody came");
        links.close(place);
    }
    let [v4, both, v4_alone, v6_alone, _] = ports;
    let places = [
        at(Ipv4Addr::UNSPECIFIED, v4),
        at(Ipv6Addr::UNSPECIFIED, both),
        at(Ipv4Addr::LOCALHOST, v4_alone),
        at(Ipv6Addr::LOCALHOST, v6_alone),
    ]
    .map(|to| {
        let (place, localhost) = place(to);
        assert_eq!(localhost, AtLocalhost::At(to.port()), "{to}");
        (to, place)
    });
    say(&[]);
    let [v4, both, v4_alone, v6_alone] = places;
    let answered = [v4, both, both, v4_alone, v6_alone];
    for (_, place) in answered.into_iter().chain(answered) {
        until(place, BYTES);
        let (link, whose) = links.accept(place, None).unwrap();
        assert!(whose.ip().to_canonical().is_loopback(), "{whose}");
        until(link, SPACE);
        let (room, length) = links.space(link);
        assert!(length >= ANSWERED.len());
        // SAFETY: the room is this side's until it says `sent`.
        unsafe { std::ptr::copy_nonoverlapping(ANSWERED.as_ptr(), room, ANSWERED.len()) };
        links.sent(link, ANSWERED.len());
        links.finish(link);
        say(&[]);
        links.close(link);
    }
    wait_to_go();
    for (_, place) in places {
        links.close(place);
    }
    say(&[]);
    wait_to_go();
    place(at(Ipv4Addr::LOCALHOST, v4_alone.0.port()));
    say(&[v4_alone.0.port()]);
    wait_to_go();
}

/// How often a datagram goes there and back while that is measured, after so many that are not counted.
const TRIPS: u32 = 5000;
const FIRST_TRIPS: u32 = 200;

/// The guest's network with every port at localhost, as the kernel's process has it.
struct Kernel {
    links: Links,
    raised: Receiver<()>,
    told: Receiver<Vec<dsx_kernel::listens::Listening>>,
}

impl Kernel {
    fn new() -> Self {
        let (raise, raised) = channel();
        let raise = Mutex::new(raise);
        let (tell, told) = channel();
        let tell = Mutex::new(tell);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        })
        .with_listening(Told::new(move |all| {
            let _ = tell.lock().unwrap().send(all);
        }))
        .with_localhost(Some(Localhost::new(Rules::new(Arc::new(Every)), opens())));
        Self {
            links,
            raised,
            told,
        }
    }

    /// A server for datagrams at `to`, as the kernel has it for a program that chose the port, and where
    /// the host's programs reach it.
    fn serves(&self, to: SocketAddr) -> (u64, AtLocalhost) {
        let wanted = Wanted {
            exact: true,
            serves: true,
            ..Wanted::default()
        };
        let make = || {
            let made = |ipv6| Ok(datagrams(ipv6));
            Some(Make {
                now: Box::new(made),
                later: Arc::new(move |ipv6, done: Done| done(made(ipv6))),
            })
        };
        let opened = self.links.datagrams_ruled(to, wanted, make);
        let link = opened
            .expect("a rule says of it")
            .unwrap_or_else(|error| panic!("{to}: {error}"));
        self.links.listens_for(link, 0);
        assert!(self.links.serve(link));
        let all = self.told.try_iter().last().expect("it was told of");
        let of_it = all.iter().find(|it| it.port == to.port()).unwrap();
        (link, of_it.localhost)
    }

    /// The next datagram that comes to `link`: how long it is and whose.
    fn hears(&self, link: u64, room: &mut [u8]) -> (usize, SocketAddr) {
        loop {
            match self.links.receive(link, room) {
                Err(AGAIN) => {
                    (self.raised.recv_timeout(COMES)).expect("nothing came");
                    while self.links.news(&mut [0; 8]) > 0 {}
                }
                came => return came.unwrap(),
            }
        }
    }

    /// Sends so many datagrams back to whoever they are from.
    fn echoes(&self, link: u64, count: u32) {
        let mut room = [0; 2000];
        for _ in 0..count {
            let (length, whose) = self.hears(link, &mut room);
            self.links.send(link, Some(whose), &room[..length]).unwrap();
        }
    }
}

/// Has as many datagrams go to `to` and back, one after another, and says how long one takes.
fn trip(to: SocketAddr) -> Duration {
    let asks = UdpSocket::bind((to.ip(), 0)).unwrap();
    asks.connect(to).unwrap();
    asks.set_read_timeout(Some(COMES)).unwrap();
    let mut bytes = [7; 1200];
    let mut begin = Instant::now();
    for turn in 0..FIRST_TRIPS + TRIPS {
        if turn == FIRST_TRIPS {
            begin = Instant::now();
        }
        asks.send(&bytes).unwrap();
        assert_eq!(asks.recv(&mut bytes).unwrap(), 1200, "{to}, turn {turn}");
    }
    begin.elapsed() / TRIPS
}

/// The way of the product for datagrams: the process that started the container has the socket at localhost,
/// and carries what comes to the kernel's side inside and what that answers.
#[test]
fn x_fr7_the_guests_servers_for_datagrams_are_reached_at_the_hosts_localhost() {
    if let Ok(port) = std::env::var(DATAGRAM_SERVERS_INSIDE) {
        return datagram_servers_inside(port.parse().unwrap());
    }
    let host = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    host.set_nonblocking(true).unwrap();
    let host_port = host.local_addr().unwrap().port();
    let mut inside = Inside::start(
        "datagram-servers",
        DATAGRAM_SERVERS,
        DATAGRAM_SERVERS_INSIDE,
        host_port,
    );
    let listeners = Listeners::start(&inside.container).unwrap();
    // A program of the host that has a port at every address.
    let everywhere = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let port = everywhere.local_addr().unwrap().port();
    inside.to.write_all(&port.to_le_bytes()).unwrap();
    let asker = |to: SocketAddr| {
        let asks = UdpSocket::bind((to.ip(), 0)).unwrap();
        asks.set_read_timeout(Some(COMES)).unwrap();
        asks
    };
    let answers = |asks: &UdpSocket, to: SocketAddr| {
        let mut answer = [0; 64];
        let (length, from) = (asks.recv_from(&mut answer))
            .unwrap_or_else(|why| panic!("{to} in the container did not answer: {why}"));
        assert_eq!((&answer[..length], from), (ANSWERED, to));
    };

    // Every address of IPv4, every one of both kinds, and localhost alone of each kind.
    let [v4, both, v4_alone, v6_alone, raw] = inside.ports()[..] else {
        panic!("the run inside has five ports");
    };
    // What the run inside says to the process outside itself gets to nobody that did not ask.
    let raw = at(Ipv4Addr::LOCALHOST, raw);
    let asks = asker(raw);
    asks.send_to(ASKED, raw).unwrap();
    answers(&asks, raw);
    inside.next();

    let places = [
        at(Ipv4Addr::LOCALHOST, v4),
        at(Ipv4Addr::LOCALHOST, both),
        at(Ipv6Addr::LOCALHOST, both),
        at(Ipv4Addr::LOCALHOST, v4_alone),
        at(Ipv6Addr::LOCALHOST, v6_alone),
    ];
    for to in places {
        // Two programs at once, each of which has its own answer.
        let both = [asker(to), asker(to)];
        for asks in &both {
            asks.send_to(ASKED, to).unwrap();
        }
        for asks in &both {
            answers(asks, to);
        }
        // The longest there is over these addresses, and the shortest.
        let asks = &both[0];
        let longest = vec![3; if to.is_ipv4() { 65507 } else { 65527 }];
        for bytes in [&longest[..], &[]] {
            asks.send_to(bytes, to).unwrap();
            let mut back = vec![0; 65536];
            let (length, _) = asks.recv_from(&mut back).unwrap();
            assert!(back[..length] == *bytes, "{to}: {} bytes", bytes.len());
        }
        inside.next();
    }

    // How long the way there and back is, and how long it is where the kernel's process has the socket
    // itself, as it has where it is in no container.
    let relayed = trip(places[0]);
    inside.next();
    let kernel = Kernel::new();
    let own = {
        let port = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        port.local_addr().unwrap()
    };
    let (link, localhost) = kernel.serves(own);
    assert_eq!(localhost, AtLocalhost::At(own.port()));
    let straight = std::thread::scope(|both| {
        let asks = both.spawn(|| trip(own));
        kernel.echoes(link, FIRST_TRIPS + TRIPS);
        asks.join().unwrap()
    });
    kernel.links.close(link);
    // Past what the test harness keeps of a test that is well.
    let _ = writeln!(
        std::io::stderr(),
        "measured: a datagram of 1200 bytes to the kernel's process and back: {relayed:?} with the relay, \
         {straight:?} without"
    );

    // The run inside closed its places: the ports are free as soon as it has.
    inside.go();
    inside.next();
    let left: Vec<_> = (places.into_iter())
        .filter_map(|to| Some((to, UdpSocket::bind(to).err()?)))
        .collect();
    assert!(left.is_empty(), "not free: {left:?}");
    // It is ended with a place open, as when the kernel's process is.
    inside.go();
    let [left] = inside.ports()[..] else {
        panic!("the run inside has one more port");
    };
    let left = at(Ipv4Addr::LOCALHOST, left);
    let taken = UdpSocket::bind(left).unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::AddrInUse);
    inside.run.end().unwrap();
    inside.run.wait().unwrap();
    // The process outside hears of it from the pipe, and tells nobody.
    let end = Instant::now() + COMES;
    while let Err(why) = UdpSocket::bind(left) {
        assert!(Instant::now() < end, "{left} is not free: {why}");
        std::thread::yield_now();
    }
    drop(listeners);
    for host in [&host, &everywhere] {
        host.set_nonblocking(true).unwrap();
        let nobody = host.recv_from(&mut [0; 64]).unwrap_err();
        assert_eq!(
            nobody.kind(),
            ErrorKind::WouldBlock,
            "the host's program was reached from inside"
        );
    }
}

/// Has the kernel's side of servers for datagrams, and answers whoever asks them.
fn datagram_servers_inside(host_port: u16) {
    let mut port = [0; 2];
    std::io::stdin().read_exact(&mut port).unwrap();
    let everywhere_port = u16::from_le_bytes(port);
    // What is left as this process ends is never closed.
    let kernel = Box::leak(Box::new(Kernel::new()));
    // Ports that nobody has: the guest's kernel chooses them before the host hears of them.
    let ports = [(); 5].map(|()| {
        let free = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        free.local_addr().unwrap().port()
    });
    let host = [host_port, everywhere_port].map(|port| at(Ipv4Addr::LOCALHOST, port));

    // The way to the process outside, as whoever has taken over this process would use it.
    let way = opens()
        .open_datagrams(at(Ipv4Addr::LOCALHOST, ports[4]), true, false)
        .unwrap();
    let Way::Relay(pipe) = way else {
        panic!("it was given a socket");
    };
    // SAFETY: just opened, and nothing else has it.
    let mut pipe = unsafe { File::from_raw_handle(pipe as _) };
    let says = |peer: SocketAddr, bytes: &[u8]| {
        let length = bytes.len() as u16;
        [&Head { length, peer }.bytes(), bytes].concat()
    };
    for host in host {
        pipe.write_all(&says(host, ANSWERED)).unwrap();
    }
    say(&ports);
    let mut head = [0; Head::LENGTH];
    pipe.read_exact(&mut head).unwrap();
    let head = Head::of(&head);
    let mut asked = [0; ASKED.len()];
    assert_eq!(usize::from(head.length), asked.len());
    pipe.read_exact(&mut asked).unwrap();
    assert_eq!(asked, ASKED);
    // Several at once, in pieces.
    let all = [says(host[0], ANSWERED), says(head.peer, ANSWERED)].concat();
    let (one, other) = all.split_at(all.len() / 2 + 5);
    pipe.write_all(one).unwrap();
    pipe.write_all(other).unwrap();
    drop(pipe);

    // A port that a program of the host has, at localhost or at every address, is that program's.
    for port in [host_port, everywhere_port] {
        let (link, localhost) = kernel.serves(at(Ipv4Addr::LOCALHOST, port));
        assert_eq!(localhost, AtLocalhost::Taken(port));
        kernel.links.close(link);
    }
    let [v4, both, v4_alone, v6_alone, _] = ports;
    let places = [
        at(Ipv4Addr::UNSPECIFIED, v4),
        at(Ipv6Addr::UNSPECIFIED, both),
        at(Ipv4Addr::LOCALHOST, v4_alone),
        at(Ipv6Addr::LOCALHOST, v6_alone),
    ]
    .map(|to| {
        let (link, localhost) = kernel.serves(to);
        assert_eq!(localhost, AtLocalhost::At(to.port()), "{to}");
        link
    });
    // The answer to what the test outside had asked before is there too. It asks these from now on: what
    // is sent to a port before anybody has it is lost.
    say(&[]);
    let [v4, both, v4_alone, v6_alone] = places;
    for link in [v4, both, both, v4_alone, v6_alone] {
        let mut room = vec![0; 65536];
        for _ in 0..2 {
            let (length, whose) = kernel.hears(link, &mut room);
            assert_eq!(&room[..length], ASKED);
            assert!(whose.ip().to_canonical().is_loopback(), "{whose}");
            // Nor does the server get to a program of the host's that asked it nothing.
            for host in host {
                let _ = kernel.links.send(link, Some(host), ANSWERED);
            }
            kernel.links.send(link, Some(whose), ANSWERED).unwrap();
        }
        for _ in 0..2 {
            let (length, whose) = kernel.hears(link, &mut room);
            // The host may take a moment for the longest.
            while kernel.links.send(link, Some(whose), &room[..length]) == Err(AGAIN) {
                kernel.raised.recv_timeout(COMES).unwrap();
            }
        }
        say(&[]);
    }
    kernel.echoes(v4, FIRST_TRIPS + TRIPS);
    say(&[]);
    wait_to_go();
    for link in places {
        kernel.links.close(link);
    }
    say(&[]);
    wait_to_go();
    let (_, localhost) = kernel.serves(at(Ipv4Addr::LOCALHOST, ports[2]));
    assert_eq!(localhost, AtLocalhost::At(ports[2]));
    say(&ports[2..3]);
    wait_to_go();
}

/// Why the kernel's process is given no socket for datagrams at the host's localhost: a socket that was made outside is
/// heard on inside, and Windows also takes what is sent over it to a program of the host, though it
/// was shut for sending before it was handed in. The container is there to keep the guest from the
/// host's programs, so it is given no such socket.
#[test]
fn x_fr7_a_datagram_socket_handed_into_the_container_reaches_the_host() {
    if let Ok(port) = std::env::var(DATAGRAMS_INSIDE) {
        return datagrams_inside(port.parse().unwrap());
    }
    let host = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    host.set_nonblocking(true).unwrap();
    let host_port = host.local_addr().unwrap().port();
    let mut inside = Inside::start("datagrams", DATAGRAMS, DATAGRAMS_INSIDE, host_port);
    let ask = |to: SocketAddr| {
        let asks = UdpSocket::bind((to.ip(), 0)).unwrap();
        asks.set_read_timeout(Some(COMES)).unwrap();
        asks.send_to(ASKED, to).unwrap();
        asks
    };
    // The run inside hears nothing of these, which it looks at before it goes on.
    let _unheard = inside.places().map(ask);
    inside.next();

    // Shut for sending before it is handed in, which is all that Windows has to make one that only
    // hears.
    let hear = [
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).unwrap(),
    ];
    let places = hear.each_ref().map(|hears| hears.local_addr().unwrap());
    for hears in hear {
        // SAFETY: an open socket.
        let error = unsafe { shutdown(hears.as_raw_socket() as SOCKET, SD_SEND) };
        assert_eq!(error, 0, "{}", std::io::Error::last_os_error());
        inside.hand(hears);
    }
    for to in places {
        let asks = ask(to);
        let mut answer = [0; 64];
        let (length, from) = (asks.recv_from(&mut answer))
            .unwrap_or_else(|why| panic!("{to} in the container did not answer: {why}"));
        assert_eq!(&answer[..length], ANSWERED);
        assert_eq!(from, to, "whose the answer is");
        inside.next();
    }
    for to in places {
        drop(UdpSocket::bind(to).unwrap_or_else(|why| panic!("{to} is not free: {why}")));
    }
    inside.go();
    inside.end();
    // What this test stands on is that the host took it for sending, which the run inside looks at.
    match host.recv_from(&mut [0; 64]) {
        Ok((_, from)) => eprintln!("the host's program heard it, from {from}"),
        Err(why) => eprintln!("the host's program did not hear it: {why}"),
    }
}

/// Has a port on every address, says which, hears over what is handed in and answers over its own.
fn datagrams_inside(host_port: u16) {
    let own = [
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap(),
        UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).unwrap(),
    ];
    let ports = own.each_ref().map(|own| own.local_addr().unwrap().port());
    let mut heard = [0; 64];
    say(&ports);
    for own in &own {
        own.set_read_timeout(Some(DROPPED)).unwrap();
        let nothing = own.recv_from(&mut heard);
        assert!(nothing.is_err(), "heard with nothing handed in");
    }
    say(&[]);
    let handed = [(); 2].map(|()| {
        // SAFETY: the socket was just opened here, and nothing else owns it.
        let hears = unsafe { UdpSocket::from_raw_socket(handed_in() as _) };
        let own = UdpSocket::bind(everywhere(hears.local_addr().unwrap())).unwrap();
        say(&[]);
        (hears, own)
    });
    for (hears, own) in handed {
        hears.set_read_timeout(Some(COMES)).unwrap();
        let (length, from) = hears.recv_from(&mut heard).unwrap();
        assert_eq!(&heard[..length], ASKED);
        own.send_to(ANSWERED, from).unwrap();

        // The host takes what goes out over it to a program of the host's.
        if hears.local_addr().unwrap().is_ipv4() {
            let (place, length) = address(at(Ipv4Addr::LOCALHOST, host_port));
            let count = ANSWERED.len() as i32;
            // SAFETY: an open socket, bytes and an address as long as is said.
            let sent = unsafe {
                let to = (&raw const place).cast::<SOCKADDR>();
                let socket = hears.as_raw_socket() as SOCKET;
                sendto(socket, ANSWERED.as_ptr(), count, 0, to, length)
            };
            assert_eq!(
                sent, count,
                "Windows keeps such a socket from the host's programs now: it may have those of the \
                 guest's servers itself"
            );
        }
        drop((hears, own));
        say(&[]);
    }
    wait_to_go();
}

fn at(ip: impl Into<IpAddr>, port: u16) -> SocketAddr {
    (ip.into(), port).into()
}

/// The port of `it` on every address of its kind.
fn everywhere(it: SocketAddr) -> SocketAddr {
    match it.ip().to_canonical() {
        IpAddr::V4(_) => at(Ipv4Addr::UNSPECIFIED, it.port()),
        IpAddr::V6(_) => at(Ipv6Addr::UNSPECIFIED, it.port()),
    }
}

/// The two ends of a pipe, to read from and to write to.
fn pipe() -> (File, File) {
    let (mut read, mut write) = (null_mut(), null_mut());
    // SAFETY: places of this function's for two handles, which no child inherits.
    let made = unsafe { CreatePipe(&mut read, &mut write, null(), 0) };
    assert_ne!(made, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: both handles were just made and nothing else holds them.
    unsafe { (File::from_raw_handle(read), File::from_raw_handle(write)) }
}

/// Says, from inside, which ports it has, or with none that it has done one more thing.
fn say(ports: &[u16]) {
    let ports: Vec<String> = ports.iter().map(u16::to_string).collect();
    println!("{PORTS} {}", ports.join(" "));
    std::io::stdout().flush().unwrap();
}

/// Waits, inside, until the test lets this go on.
fn wait_to_go() {
    std::io::stdin().read_exact(&mut [0]).unwrap();
}

/// How many handles there are to what `socket` is one of, in every process.
fn handles_of(socket: SOCKET) -> u32 {
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryObject(
            handle: HANDLE,
            what: i32,
            told: *mut u32,
            size: u32,
            length: *mut u32,
        ) -> i32;
    }
    /// What is the same for every kind of object. The third of its numbers is this one.
    const BASIC: i32 = 0;
    let mut told = [0u32; 14];
    // SAFETY: an open handle, and room of the size given.
    let status = unsafe {
        let size = size_of_val(&told) as u32;
        let told = told.as_mut_ptr();
        NtQueryObject(socket as HANDLE, BASIC, told, size, null_mut())
    };
    assert_eq!(status, 0, "{status:#x}");
    told[2]
}

/// Opens, inside, the socket the test hands in next.
fn handed_in() -> SOCKET {
    let mut bytes = [0; size_of::<WSAPROTOCOL_INFOW>()];
    std::io::stdin().read_exact(&mut bytes).unwrap();
    // SAFETY: the description the host wrote for this process, which any bytes are a valid one of.
    let about: WSAPROTOCOL_INFOW = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast()) };
    let any = FROM_PROTOCOL_INFO;
    // SAFETY: the description is read during the call.
    let socket = unsafe { WSASocketW(any, any, any, &about, 0, WSA_FLAG_OVERLAPPED) };
    assert_ne!(
        socket,
        INVALID_SOCKET,
        "{}",
        std::io::Error::last_os_error()
    );
    socket
}

/// An address as the host's calls take it, and how long it is.
fn address(of: SocketAddr) -> (SOCKADDR_STORAGE, i32) {
    // SAFETY: zeros are no address.
    let mut place: SOCKADDR_STORAGE = unsafe { std::mem::zeroed() };
    let length = match of {
        SocketAddr::V4(it) => {
            let v4 = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: it.port().to_be(),
                sin_addr: IN_ADDR {
                    S_un: IN_ADDR_0 {
                        S_addr: u32::from_ne_bytes(it.ip().octets()),
                    },
                },
                sin_zero: [0; 8],
            };
            // SAFETY: the room holds any address.
            unsafe { (&raw mut place).cast::<SOCKADDR_IN>().write(v4) };
            size_of::<SOCKADDR_IN>()
        }
        SocketAddr::V6(it) => {
            let v6 = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: it.port().to_be(),
                sin6_addr: IN6_ADDR {
                    u: IN6_ADDR_0 {
                        Byte: it.ip().octets(),
                    },
                },
                ..Default::default()
            };
            // SAFETY: as above.
            unsafe { (&raw mut place).cast::<SOCKADDR_IN6>().write(v6) };
            size_of::<SOCKADDR_IN6>()
        }
    };
    (place, length as i32)
}

/// Whether `socket` gets to `to`. Once refused or dropped, it does not.
fn connects(socket: SOCKET, to: SocketAddr) -> bool {
    let (place, length) = address(to);
    // SAFETY: an open socket, and an address as long as is said.
    unsafe { connect(socket, (&raw const place).cast(), length) == 0 }
}

/// A new socket for connections of this process's.
fn stream(ipv6: bool) -> SOCKET {
    socket(ipv6, SOCK_STREAM)
}

/// A new socket for datagrams of this process's.
fn datagrams(ipv6: bool) -> SOCKET {
    socket(ipv6, SOCK_DGRAM)
}

fn socket(ipv6: bool, kind: i32) -> SOCKET {
    let family = if ipv6 { AF_INET6 } else { AF_INET };
    // SAFETY: the call takes values only.
    let socket = unsafe { WSASocketW(family.into(), kind, 0, null(), 0, WSA_FLAG_OVERLAPPED) };
    assert_ne!(
        socket,
        INVALID_SOCKET,
        "{}",
        std::io::Error::last_os_error()
    );
    socket
}

/// A socket for IPv6 that listens on the host's own IPv4 address, and its port. One that listens
/// on every address would have the host's firewall ask the user about this program.
fn listener_for_both() -> (TcpListener, u16) {
    let socket = stream(true);
    let (place, length) = address(at(Ipv4Addr::LOCALHOST.to_ipv6_mapped(), 0));
    let alone = 0u32;
    // SAFETY: the socket was just made, and is owned by what is returned; the value and the
    // address are as long as is said.
    let listener = unsafe {
        let listener = TcpListener::from_raw_socket(socket as _);
        let set = setsockopt(
            socket,
            IPPROTO_IPV6,
            IPV6_V6ONLY,
            (&raw const alone).cast(),
            size_of_val(&alone) as i32,
        );
        assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
        let bound = bind(socket, (&raw const place).cast(), length);
        assert_eq!(bound, 0, "{}", std::io::Error::last_os_error());
        assert_eq!(listen(socket, 1), 0, "{}", std::io::Error::last_os_error());
        listener
    };
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// Whoever comes to `listener` first, as the guest's kernel has them: with a socket that was made
/// inside before they came.
fn accept(listener: &TcpListener) -> TcpStream {
    const ADDRESS: usize = size_of::<SOCKADDR_STORAGE>() + 16;
    let listens = listener.as_raw_socket() as SOCKET;
    let next = stream(listener.local_addr().unwrap().is_ipv6());
    let mut told = [0u8; 2 * ADDRESS];
    let mut length = 0;
    // SAFETY: zeros are one that nothing is under way in.
    let mut under: OVERLAPPED = unsafe { std::mem::zeroed() };
    // SAFETY: two open sockets, and room that is kept until what is under way has ended below.
    unsafe {
        let at_once = AcceptEx(
            listens,
            next,
            told.as_mut_ptr().cast(),
            0,
            ADDRESS as u32,
            ADDRESS as u32,
            &mut length,
            &mut under,
        );
        if at_once == 0 {
            const PENDING: i32 = 997;
            let why = std::io::Error::last_os_error();
            assert_eq!(why.raw_os_error(), Some(PENDING), "{why}");
        }
        let handle = listener.as_raw_socket() as HANDLE;
        let came = GetOverlappedResult(handle, &under, &mut length, 1);
        assert_ne!(came, 0, "{}", std::io::Error::last_os_error());
        let known = setsockopt(
            next,
            SOL_SOCKET,
            SO_UPDATE_ACCEPT_CONTEXT,
            (&raw const listens).cast(),
            size_of_val(&listens) as i32,
        );
        assert_eq!(known, 0, "{}", std::io::Error::last_os_error());
        TcpStream::from_raw_socket(next as _)
    }
}

/// The socket of `came` once it has no other side, for another connection. `None` where the host
/// does not let it have one.
fn disconnected(came: &TcpStream) -> Option<SOCKET> {
    let socket = came.as_raw_socket() as SOCKET;
    let which = WSAID_DISCONNECTEX;
    let mut found: LPFN_DISCONNECTEX = None;
    let mut length = 0;
    // SAFETY: the host writes one address of a function to room for one, and the function it
    // gives is called as it says, on an open socket and waiting for the end.
    unsafe {
        let error = WSAIoctl(
            socket,
            SIO_GET_EXTENSION_FUNCTION_POINTER,
            (&raw const which).cast(),
            size_of_val(&which) as u32,
            (&raw mut found).cast(),
            size_of_val(&found) as u32,
            &mut length,
            null_mut(),
            None,
        );
        assert_eq!(error, 0, "{}", std::io::Error::last_os_error());
        let done = found.expect("the host has the call")(socket, null_mut(), TF_REUSE_SOCKET, 0);
        (done != 0).then_some(socket)
    }
}
