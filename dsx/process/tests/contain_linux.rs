//! A program in the host's container on Linux: it runs, writes where it was let in, and is
//! refused the user's other files, the host's processes, the host's abstract Unix sockets and new
//! namespaces. Its network namespace is its own on every kernel. Started by the host's
//! administrator, as DSA's service starts it, it reaches the network through the host's own
//! sockets, and still nothing of the host's: no service of the host's over its loopback or its own
//! address reaches it or is reached, but for the host's resolver.
#![cfg(target_os = "linux")]

use dsx_process::contain::Container;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::time::Duration;

const TEST: &str = "fr52_a_program_in_the_linux_container_is_refused_what_it_was_not_let_into";
const NETWORK_TEST: &str = "fr28_the_guest_reaches_the_network_and_none_of_the_hosts_own_services";
/// Set for the run of a test that is inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_THE_CONTAINER";
/// The network namespace of the run outside.
const HOST_NETWORK: &str = "DSX_TEST_HOST_NETWORK";
/// The host's services the run outside keeps, for the run inside to try: a TCP listener and a
/// UDP socket on the host's loopback, and the same on the host's own address.
const HOST_SERVICES: &str = "DSX_TEST_HOST_SERVICES";
/// The line the run inside writes once it listens, with its two ports.
const LISTENING: &str = "dsx-test-listening";
/// A name of the network every CI runner reaches, and its port.
const OUT_THERE: (&str, u16) = ("github.com", 443);
/// How long a connection that is not to be made is waited for.
const NOT_MADE: Duration = Duration::from_secs(3);

fn folders() -> (PathBuf, PathBuf) {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("contain-linux");
    (base.join("shared"), base.join("kept"))
}

/// The network namespace this process is in.
fn network() -> String {
    let link = std::fs::read_link("/proc/self/ns/net").unwrap();
    link.to_string_lossy().into_owned()
}

/// The abstract Unix address the run outside listens on, and its length.
fn abstract_address() -> (libc::sockaddr_un, libc::socklen_t) {
    let name = format!("\0dsx-test-abstract-{}", std::process::id());
    let name = match std::env::var(INSIDE) {
        // Inside, its own id is 1: the name comes from the run outside.
        Ok(outside) if outside != "1" => format!("\0dsx-test-abstract-{outside}"),
        _ => name,
    };
    // SAFETY: a zeroed address is valid.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (to, from) in address.sun_path.iter_mut().zip(name.as_bytes()) {
        *to = *from as libc::c_char;
    }
    let length = std::mem::size_of::<libc::sa_family_t>() + name.len();
    (address, length as libc::socklen_t)
}

/// A host's abstract socket that nothing inside may reach, kept while the run inside goes.
fn listen_abstract() -> i32 {
    let (address, length) = abstract_address();
    // SAFETY: plain calls with plain values and this frame's address.
    unsafe {
        let socket = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        assert!(socket >= 0);
        assert_eq!(
            libc::bind(socket, std::ptr::from_ref(&address).cast(), length),
            0
        );
        assert_eq!(libc::listen(socket, 1), 0);
        socket
    }
}

/// Whether a connection to the host's abstract socket is refused.
fn abstract_refused() -> bool {
    let (address, length) = abstract_address();
    // SAFETY: plain calls with plain values.
    unsafe {
        let socket = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        assert!(socket >= 0);
        let reached = libc::connect(socket, std::ptr::from_ref(&address).cast(), length);
        libc::close(socket);
        reached != 0
    }
}

/// Whether a socket of `family` and `protocol` can be made here.
fn makes(family: i32, kind: i32, protocol: i32) -> bool {
    // SAFETY: plain values.
    let socket = unsafe { libc::socket(family, kind | libc::SOCK_CLOEXEC, protocol) };
    if socket >= 0 {
        // SAFETY: made just now.
        unsafe { libc::close(socket) };
    }
    socket >= 0
}

#[test]
fn fr52_a_program_in_the_linux_container_is_refused_what_it_was_not_let_into() {
    if std::env::var_os(INSIDE).is_some() {
        return inside();
    }
    let (shared, kept) = folders();
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("secret"), b"not for the container").unwrap();
    let _ = std::fs::remove_file(shared.join("written"));
    let listening = listen_abstract();
    // Read before the container starts, by this test's only thread that sets them.
    std::env::set_var(INSIDE, std::process::id().to_string());
    std::env::set_var(HOST_NETWORK, network());
    let container = Container::open("dsx-test").unwrap();
    container.admit_writing(&shared).unwrap();
    let program = std::env::current_exe().unwrap();
    let run = container
        .start(
            &program,
            &[TEST, "--exact", "--nocapture", "--test-threads=1"],
        )
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    assert_eq!(run.wait().unwrap(), 0, "the run inside failed");
    assert_eq!(
        std::fs::read(shared.join("written")).unwrap(),
        b"from inside"
    );
    // SAFETY: the socket is this test's own.
    unsafe { libc::close(listening) };
}

fn inside() {
    let (shared, kept) = folders();
    std::fs::write(shared.join("written"), b"from inside").expect("the shared folder");
    let refused = std::fs::read(kept.join("secret"));
    assert!(refused.is_err(), "a file outside was read");
    // The program is the first of its own processes.
    assert_eq!(std::process::id(), 1);
    // A network namespace of its own, whatever the kernel's Landlock can do.
    assert_ne!(
        network(),
        std::env::var(HOST_NETWORK).unwrap(),
        "the container is in the host's network namespace"
    );
    // SAFETY: plain calls with plain values.
    unsafe {
        assert_ne!(
            libc::unshare(libc::CLONE_NEWUSER),
            0,
            "a namespace was made"
        );
        assert_ne!(libc::unshare(libc::CLONE_NEWNS), 0, "a namespace was made");
    }
    assert!(
        abstract_refused(),
        "an abstract socket of the host's was reached"
    );
    // Started by the user, the container has no network of the host's, and no routing socket.
    assert!(
        !makes(libc::AF_NETLINK, libc::SOCK_RAW, libc::NETLINK_ROUTE),
        "a netlink socket was made"
    );
}

/// The first address of the host's own that is not its loopback: the one it reaches the
/// network from.
fn own_address() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    // Nothing is sent: connecting a datagram socket only picks its way.
    socket.connect("192.0.2.1:9").unwrap();
    socket.local_addr().unwrap().ip()
}

/// The host's services the run inside tries, by the addresses they listen at.
struct Services {
    streams: Vec<TcpListener>,
    datagrams: Vec<UdpSocket>,
}

impl Services {
    fn new(own: IpAddr) -> Self {
        let mut streams = Vec::new();
        let mut datagrams = Vec::new();
        for at in [IpAddr::V4(Ipv4Addr::LOCALHOST), own] {
            let stream = TcpListener::bind((at, 0)).unwrap();
            stream.set_nonblocking(true).unwrap();
            streams.push(stream);
            let datagram = UdpSocket::bind((at, 0)).unwrap();
            datagram.set_nonblocking(true).unwrap();
            datagrams.push(datagram);
        }
        Services { streams, datagrams }
    }

    /// `tcp=<address>,...;udp=<address>,...`
    fn said(&self) -> String {
        let streams: Vec<String> = (self.streams.iter())
            .map(|it| it.local_addr().unwrap().to_string())
            .collect();
        let datagrams: Vec<String> = (self.datagrams.iter())
            .map(|it| it.local_addr().unwrap().to_string())
            .collect();
        format!("tcp={};udp={}", streams.join(","), datagrams.join(","))
    }

    fn heard(said: &str) -> (Vec<SocketAddr>, Vec<SocketAddr>) {
        let mut found = (Vec::new(), Vec::new());
        for part in said.split(';') {
            let (kind, addresses) = part.split_once('=').unwrap();
            let addresses = addresses
                .split(',')
                .map(|it| it.parse::<SocketAddr>().unwrap());
            match kind {
                "tcp" => found.0.extend(addresses),
                _ => found.1.extend(addresses),
            }
        }
        found
    }

    /// Nothing from inside reached any of them.
    fn untouched(&self) {
        for stream in &self.streams {
            let taken = stream.accept();
            assert!(
                matches!(&taken, Err(why) if why.kind() == ErrorKind::WouldBlock),
                "the guest connected to the host's {}",
                stream.local_addr().unwrap()
            );
        }
        for datagram in &self.datagrams {
            let mut room = [0u8; 64];
            let got = datagram.recv_from(&mut room);
            assert!(
                matches!(&got, Err(why) if why.kind() == ErrorKind::WouldBlock),
                "the guest sent to the host's {}",
                datagram.local_addr().unwrap()
            );
        }
    }
}

/// Both ends of a pipe: the one read from, the one written to.
fn pipe() -> (File, File) {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for both.
    assert_eq!(
        unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) },
        0
    );
    // SAFETY: made just now, and this test's own.
    unsafe { (File::from_raw_fd(ends[0]), File::from_raw_fd(ends[1])) }
}

#[test]
fn fr28_the_guest_reaches_the_network_and_none_of_the_hosts_own_services() {
    if std::env::var_os(INSIDE).is_some() {
        return inside_network();
    }
    // The guard is attached by the host's administrator, as DSA's service is on users'
    // computers; CI runs this test with sudo, and a user's run of the suite leaves it.
    // SAFETY: a plain call.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("{NETWORK_TEST} needs the host's administrator (sudo): not run");
        return;
    }
    let user = std::env::var("SUDO_USER")
        .expect("run by sudo, which says whose container this is (SUDO_USER)");
    let listening = listen_abstract();
    let own = own_address();
    let services = Services::new(own);
    std::env::set_var(INSIDE, std::process::id().to_string());
    std::env::set_var(HOST_NETWORK, network());
    std::env::set_var(HOST_SERVICES, services.said());
    let (input, to_inside) = pipe();
    let (from_inside, output) = pipe();
    let container = Container::open_for("dsx-test-network", &user).unwrap();
    let program = std::env::current_exe().unwrap();
    let run = container
        .start_into(
            &program,
            &[NETWORK_TEST, "--exact", "--nocapture", "--test-threads=1"],
            &input,
            &output,
        )
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    drop((input, output));
    let mut to_inside = Some(to_inside);
    let mut said = String::new();
    for line in BufReader::new(from_inside).lines() {
        let line = line.unwrap();
        said.push_str(&line);
        said.push('\n');
        let Some(ports) = line.strip_prefix(LISTENING) else {
            continue;
        };
        // The guest listens on the host's network: nothing of the host's reaches it.
        let (streams, datagrams) = Services::heard(ports.trim());
        for at in [IpAddr::V4(Ipv4Addr::LOCALHOST), own] {
            for port in &streams {
                let reached =
                    TcpStream::connect_timeout(&SocketAddr::new(at, port.port()), NOT_MADE);
                assert!(reached.is_err(), "the host connected to the guest at {at}");
            }
            for port in &datagrams {
                let socket = UdpSocket::bind((at, 0)).unwrap();
                let _ = socket.send_to(b"from the host", (at, port.port()));
            }
        }
        // The run inside looks whether anything came, and ends.
        let _ = to_inside.take().map(|mut it| it.write_all(b"g"));
    }
    drop(to_inside);
    let ended = run.wait().unwrap();
    eprintln!("{said}");
    assert_eq!(ended, 0, "the run inside failed");
    services.untouched();
    // SAFETY: the socket is this test's own.
    unsafe { libc::close(listening) };
}

fn inside_network() {
    assert_ne!(
        network(),
        std::env::var(HOST_NETWORK).unwrap(),
        "the container is in the host's network namespace"
    );
    assert!(
        abstract_refused(),
        "an abstract socket of the host's was reached"
    );
    // The host's networks' news, and nothing more of the host's network.
    assert!(
        makes(libc::AF_NETLINK, libc::SOCK_RAW, libc::NETLINK_ROUTE),
        "no routing socket of the host's"
    );
    assert!(
        !makes(libc::AF_NETLINK, libc::SOCK_RAW, libc::NETLINK_SOCK_DIAG),
        "a socket that lists every socket of the host was made"
    );
    // The network, by a name the host's resolver answers.
    let reached = OUT_THERE
        .to_socket_addrs()
        .expect("the host's resolver answered no name")
        .any(|at| TcpStream::connect_timeout(&at, Duration::from_secs(10)).is_ok());
    assert!(reached, "{}:{} was not reached", OUT_THERE.0, OUT_THERE.1);
    // None of the host's services, at its loopback or its own address.
    let (streams, datagrams) = Services::heard(&std::env::var(HOST_SERVICES).unwrap());
    for at in streams {
        let reached = TcpStream::connect_timeout(&at, NOT_MADE);
        assert!(reached.is_err(), "the guest connected to the host's {at}");
    }
    for at in datagrams {
        let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
        // Refused at once, or dropped: the run outside sees nothing came either way.
        let _ = socket.send_to(b"from the guest", at);
    }
    // And none of them reaches a socket of the guest's.
    let stream = TcpListener::bind("0.0.0.0:0").unwrap();
    stream.set_nonblocking(true).unwrap();
    let datagram = UdpSocket::bind("0.0.0.0:0").unwrap();
    datagram.set_nonblocking(true).unwrap();
    println!(
        "{LISTENING} tcp={};udp={}",
        stream.local_addr().unwrap(),
        datagram.local_addr().unwrap()
    );
    std::io::stdout().flush().unwrap();
    let mut word = [0u8; 1];
    let _ = std::io::stdin().read(&mut word);
    let taken = stream.accept();
    assert!(
        matches!(&taken, Err(why) if why.kind() == ErrorKind::WouldBlock),
        "the host connected to the guest"
    );
    let mut room = [0u8; 64];
    let got = datagram.recv_from(&mut room);
    assert!(
        matches!(&got, Err(why) if why.kind() == ErrorKind::WouldBlock),
        "the host sent to the guest"
    );
}
