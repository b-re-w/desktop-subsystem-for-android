//! A program in the host's container on Linux: it runs, writes where it was let in, and is
//! refused the user's other files, the host's processes, the host's abstract Unix sockets and new
//! namespaces. Its network namespace is its own on every kernel. Started by the host's
//! administrator, as DSA's service starts it, it reaches the network through the host's own
//! sockets, and still none of the host's services: its connections and datagrams to the host's
//! loopback or own addresses are refused at once, but for the host's resolver, while the host's
//! programs reach its listeners there. The program is known by its own process number, and has
//! the session of the user it runs as, also the one they begin after signing out.
#![cfg(target_os = "linux")]

use dsx_process::contain::Container;
use dsx_transport::socket_path;
use std::ffi::CString;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket,
};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

const TEST: &str = "fr52_a_program_in_the_linux_container_is_refused_what_it_was_not_let_into";
const AT_ONCE_TEST: &str = "fr49_containers_started_at_the_same_time_all_start";
const NETWORK_TEST: &str = "fr28_the_guest_reaches_the_network_and_none_of_the_hosts_own_services";
/// Set for the run of a test that is inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_THE_CONTAINER";
/// The process number of the run outside, a file of the user's home, where there is one, and the
/// home: for the runs inside, which must reach none of them.
const OUTSIDE_PROCESS: &str = "DSX_TEST_OUTSIDE_PROCESS";
const HOME_FILE: &str = "DSX_TEST_HOME_FILE";
const HOME: &str = "DSX_TEST_HOME";
/// Set for a program that the first one inside starts, as the kernel's process starts the host
/// processes of guest processes.
const STARTED_INSIDE: &str = "DSX_TEST_STARTED_INSIDE";
/// The network namespace of the run outside.
const HOST_NETWORK: &str = "DSX_TEST_HOST_NETWORK";
/// The host's services the run outside keeps, for the run inside to try: a TCP listener and a
/// UDP socket on the host's loopback in IPv4 and IPv6, and the same on the host's own address.
const HOST_SERVICES: &str = "DSX_TEST_HOST_SERVICES";
/// The line the run inside writes once it listens, with its two ports.
const LISTENING: &str = "dsx-test-listening";
/// A name of the network every CI runner reaches, and its port.
const OUT_THERE: (&str, u16) = ("github.com", 443);
/// How long a connection or datagram between the host and the guest is waited for, and how
/// soon a refusal comes.
const REACHED: Duration = Duration::from_secs(3);
/// What the host's programs send to the guest's socket, and what it answers.
const FROM_THE_HOST: &[u8] = b"from the host";
const FROM_THE_GUEST: &[u8] = b"from the guest";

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

/// Has the runs inside know the home of the user, and a file in it that the user can read.
fn tell_of_the_home() {
    std::env::set_var(OUTSIDE_PROCESS, std::process::id().to_string());
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let entries = std::fs::read_dir(&home).into_iter().flatten().flatten();
    let mut files = entries.map(|entry| entry.path());
    let file = files.find(|it| it.is_file() && File::open(it).is_ok());
    if let Some(file) = file {
        std::env::set_var(HOME_FILE, file);
    }
    std::env::set_var(HOME, home);
}

/// The user's home and the processes outside, for the first program inside and for one it starts.
fn no_home_and_nobody_outside() {
    let (shared, kept) = folders();
    assert!(
        std::fs::read(kept.join("secret")).is_err(),
        "a file outside was read"
    );
    if let Some(file) = std::env::var_os(HOME_FILE) {
        assert!(
            File::open(&file).is_err(),
            "{file:?} of the home was opened"
        );
    }
    // What was let in may be in the home: then the way there is all there is of it.
    if let Some(home) = std::env::var_os(HOME) {
        let program = std::env::current_exe().unwrap();
        for entry in std::fs::read_dir(home).into_iter().flatten().flatten() {
            let path = entry.path();
            assert!(
                shared.starts_with(&path) || program.starts_with(&path),
                "{path:?} of the home is there"
            );
        }
    }
    let own = std::process::id();
    let seen: Vec<u32> = (std::fs::read_dir("/proc").unwrap().flatten())
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    assert!(
        seen.contains(&own) && seen.iter().all(|&it| it == own || it == 1),
        "process {own} sees others: {seen:?}"
    );
    let outside: i32 = std::env::var(OUTSIDE_PROCESS).unwrap().parse().unwrap();
    // SAFETY: a signal of 0 is none: the host only says whether one could be sent.
    let sent = unsafe { libc::kill(outside, 0) };
    let why = std::io::Error::last_os_error();
    assert_eq!(
        (sent, why.raw_os_error()),
        (-1, Some(libc::ESRCH)),
        "a signal reaches process {outside} outside"
    );
}

#[test]
fn fr52_a_program_in_the_linux_container_is_refused_what_it_was_not_let_into() {
    if std::env::var_os(STARTED_INSIDE).is_some() {
        return no_home_and_nobody_outside();
    }
    if is_inside() {
        return inside();
    }
    let _bound = bound(LOCAL_LIMIT);
    let (shared, kept) = folders();
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("secret"), b"not for the container").unwrap();
    let _ = std::fs::remove_file(shared.join("written"));
    let listening = listen_abstract();
    // Read before the container starts, by this test's only thread that sets them.
    std::env::set_var(INSIDE, std::process::id().to_string());
    std::env::set_var(HOST_NETWORK, network());
    tell_of_the_home();
    let container = Container::open("dsx-test").unwrap();
    container.admit_writing(&shared).unwrap();
    let program = std::env::current_exe().unwrap();
    waiting("the container to start");
    let run = container
        .start(
            &program,
            &[TEST, "--exact", "--nocapture", "--test-threads=1"],
        )
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    waiting("the run inside to end");
    assert_eq!(run.wait().unwrap(), 0, "the run inside failed");
    assert_eq!(
        std::fs::read(shared.join("written")).unwrap(),
        b"from inside"
    );
    // SAFETY: the socket is this test's own.
    unsafe { libc::close(listening) };
}

/// A file of an admitted folder is moved to another folder there, also in the place of one, by
/// both of the C library's calls: each makes the system call it likes.
fn moves(shared: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let folder = shared.join("moved");
    std::fs::create_dir_all(&folder).unwrap();
    let (from, to) = (shared.join("made"), folder.join("there"));
    let name = |path: &std::path::Path| CString::new(path.as_os_str().as_bytes()).unwrap();
    for replaced in [false, true] {
        if !replaced {
            let _ = std::fs::remove_file(&to);
        }
        std::fs::write(&from, b"renamed").unwrap();
        std::fs::rename(&from, &to).expect("a file is moved to another folder");
        std::fs::write(&from, b"renamed at").unwrap();
        // SAFETY: two names that end in zero and outlive the call.
        let done = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                name(&from).as_ptr(),
                libc::AT_FDCWD,
                name(&to).as_ptr(),
                0,
            )
        };
        let why = std::io::Error::last_os_error();
        assert_eq!(done, 0, "a file is not moved over another: {why}");
        assert_eq!(std::fs::read(&to).unwrap(), b"renamed at");
    }
}

fn inside() {
    let (shared, _) = folders();
    std::fs::write(shared.join("written"), b"from inside").expect("the shared folder");
    moves(&shared);
    no_home_and_nobody_outside();
    // Nor does a program that this one starts reach more, as those of guest processes are started.
    let started = std::process::Command::new(std::env::current_exe().unwrap())
        .args([TEST, "--exact", "--nocapture", "--test-threads=1"])
        .env(STARTED_INSIDE, "1")
        .status()
        .expect("a program is started inside");
    assert!(started.success(), "the program started inside failed");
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

/// How many programs of the host ask one socket of the guest's at each address before any is answered.
const AT_ONCE: usize = 40;

/// The host's own addresses the guest is kept from: its loopback in IPv4 and IPv6, where the
/// host has IPv6, and the address it reaches the network from.
fn host_addresses(own: IpAddr) -> Vec<IpAddr> {
    let mut found = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    if UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
        found.push(IpAddr::V6(Ipv6Addr::LOCALHOST));
    }
    found.push(own);
    found
}

/// The host's services the run inside tries, by the addresses they listen at.
struct Services {
    streams: Vec<TcpListener>,
    datagrams: Vec<UdpSocket>,
}

impl Services {
    fn new(at: &[IpAddr]) -> Self {
        let mut streams = Vec::new();
        let mut datagrams = Vec::new();
        for &at in at {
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
                .filter(|it| !it.is_empty())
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

thread_local! {
    /// What the test of this thread waits for now, said when its bound ([`bound`]) passes.
    static WAITING: Arc<Mutex<&'static str>> = Arc::new(Mutex::new("its start"));
}
/// How long the run inside and the run outside may take, each: the test's own bound, so that a
/// run that stops ends with what it waited for instead of holding the job. The run outside's
/// is the shorter: it ends first, and as root it shows where the run inside waits too.
const INSIDE_LIMIT: Duration = Duration::from_secs(150);
const OUTSIDE_LIMIT: Duration = Duration::from_secs(90);
/// How long a run that uses nothing of the network may take, the runs inside it included: they
/// end with it.
const LOCAL_LIMIT: Duration = Duration::from_secs(60);

/// Says what the run waits for from now on.
fn waiting(what: &'static str) {
    WAITING.with(|it| *it.lock().unwrap_or_else(|held| held.into_inner()) = what);
}

/// Ends the run once `limit` passes before what is returned is let go of, saying what it waited
/// for and where each thread of this process and of every process it started waits in the
/// kernel.
fn bound(limit: Duration) -> std::sync::mpsc::Sender<()> {
    let (done, told) = std::sync::mpsc::channel::<()>();
    let waiting = WAITING.with(Arc::clone);
    let test = std::thread::current().name().unwrap_or("?").to_owned();
    std::thread::spawn(move || {
        if told.recv_timeout(limit) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            return;
        }
        let what = *waiting.lock().unwrap_or_else(|held| held.into_inner());
        // Written to the descriptor itself: what a test prints is kept by the harness, which
        // ends here before it shows any of it.
        let mut said = std::io::stderr();
        let _ = writeln!(
            said,
            "{test} waited more than {limit:?} for {what}; where its processes wait:"
        );
        for process in family(std::process::id()) {
            let tasks = std::fs::read_dir(format!("/proc/{process}/task"));
            for task in tasks.into_iter().flatten().flatten() {
                let at = task.path();
                let read = |name: &str| {
                    std::fs::read_to_string(at.join(name))
                        .map(|text| text.trim().to_string())
                        .unwrap_or_else(|why| format!("({why})"))
                };
                let _ = writeln!(
                    said,
                    "  process {process} thread {}: {} state {} waits in {} with call {}",
                    task.file_name().to_string_lossy(),
                    read("comm"),
                    state(&read("stat")),
                    read("wchan"),
                    read("syscall"),
                );
            }
        }
        std::process::exit(1);
    });
    done
}

/// `pid` and every process that descends from it.
fn family(pid: u32) -> Vec<u32> {
    let mut parents: Vec<(u32, u32)> = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(process) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // After the name in parentheses: the state, then the parent.
        let after = stat.rsplit_once(')').map_or("", |(_, after)| after);
        if let Some(parent) = after
            .split_whitespace()
            .nth(1)
            .and_then(|it| it.parse().ok())
        {
            parents.push((process, parent));
        }
    }
    let mut found = vec![pid];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at];
        found.extend(
            parents
                .iter()
                .filter(|(_, of)| *of == parent)
                .map(|(process, _)| *process),
        );
        at += 1;
    }
    found
}

/// The state letter of a line of `/proc/<pid>/stat`.
fn state(stat: &str) -> &str {
    stat.rsplit_once(')')
        .and_then(|(_, after)| after.split_whitespace().next())
        .unwrap_or("?")
}

#[test]
fn fr28_the_guest_reaches_the_network_and_none_of_the_hosts_own_services() {
    if is_inside() {
        return inside_network();
    }
    // The guard is attached by the host's administrator, as DSA's service is on users'
    // computers; CI runs this test with sudo, and a user's run of the suite leaves it.
    // SAFETY: a plain call.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("{NETWORK_TEST} needs the host's administrator (sudo): not run");
        return;
    }
    let _bound = bound(OUTSIDE_LIMIT);
    let user = std::env::var("SUDO_USER")
        .expect("run by sudo, which says whose container this is (SUDO_USER)");
    let listening = listen_abstract();
    let hosts = host_addresses(own_address());
    let services = Services::new(&hosts);
    std::env::set_var(INSIDE, std::process::id().to_string());
    std::env::set_var(HOST_NETWORK, network());
    std::env::set_var(HOST_SERVICES, services.said());
    let (input, to_inside) = pipe();
    let (from_inside, output) = pipe();
    let container = Container::open_for("dsx-test-network", &user).unwrap();
    waiting("the container to start");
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
    waiting("the run inside to say it listens, or to end");
    // What the run inside says is shown as it comes, so a run that stops shows how far it went.
    for line in BufReader::new(from_inside).lines() {
        let line = line.unwrap();
        eprintln!("inside: {line}");
        // The test harness inside writes the test's name before it, on the same line.
        let Some((_, ports)) = line.split_once(LISTENING) else {
            continue;
        };
        // The guest listens on the host's network: the host's programs reach it at the host's
        // loopback and its own address, as other computers reach it over the network.
        let (streams, datagrams) = Services::heard(ports.trim());
        let mut connections = Vec::new();
        let mut senders = Vec::new();
        for &at in &hosts {
            for port in &streams {
                let to = SocketAddr::new(at, port.port());
                let reached = TcpStream::connect_timeout(&to, REACHED).unwrap_or_else(|why| {
                    panic!("the host did not reach the guest at {to}: {why}")
                });
                connections.push(reached);
            }
            for port in (datagrams.iter()).flat_map(|port| std::iter::repeat_n(port, AT_ONCE)) {
                let socket = UdpSocket::bind((at, 0)).unwrap();
                let to = SocketAddr::new(at, port.port());
                socket.send_to(FROM_THE_HOST, to).unwrap_or_else(|why| {
                    panic!("the host did not send to the guest at {to}: {why}")
                });
                senders.push((socket, to));
            }
        }
        // The run inside counts what came, answers each datagram once all are there, and ends.
        let count = format!("{} {}\n", hosts.len(), senders.len());
        let _ = to_inside
            .take()
            .map(|mut it| it.write_all(count.as_bytes()));
        waiting("the guest's answers");
        // The guest's socket answers the host's programs it heard from, at each address.
        for (socket, to) in senders {
            socket.set_read_timeout(Some(REACHED)).unwrap();
            let mut room = [0u8; 64];
            let (got, from) = socket
                .recv_from(&mut room)
                .unwrap_or_else(|why| panic!("the guest did not answer the host at {to}: {why}"));
            assert_eq!(&room[..got], FROM_THE_GUEST);
            assert_eq!(
                from.port(),
                to.port(),
                "the answer came from another socket"
            );
        }
        drop(connections);
        waiting("the run inside to end");
    }
    drop(to_inside);
    waiting("the container to end");
    let ended = run.wait().unwrap();
    assert_eq!(ended, 0, "the run inside failed");
    services.untouched();
    // SAFETY: the socket is this test's own.
    unsafe { libc::close(listening) };
}

/// Makes `listener`'s accept fail once `limit` passes without a connection.
fn accepts_within(listener: &TcpListener, limit: Duration) {
    use std::os::fd::AsRawFd;
    let time = libc::timeval {
        tv_sec: limit.as_secs() as libc::time_t,
        tv_usec: libc::suseconds_t::from(limit.subsec_micros() as i32),
    };
    // SAFETY: the value lives through the call, as long as is said.
    let set = unsafe {
        libc::setsockopt(
            listener.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            std::ptr::from_ref(&time).cast(),
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        )
    };
    assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
}

/// Whether `result` is the guard's refusal, at once.
fn refused_at_once<T>(result: std::io::Result<T>, began: Instant) -> bool {
    matches!(&result, Err(why) if why.raw_os_error() == Some(libc::EPERM))
        && began.elapsed() < REACHED
}

fn inside_network() {
    let _bound = bound(INSIDE_LIMIT);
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
    waiting("the host's resolver, and a connection to the network");
    // The network, by a name the host's resolver answers.
    let reached = OUT_THERE
        .to_socket_addrs()
        .expect("the host's resolver answered no name")
        .any(|at| TcpStream::connect_timeout(&at, Duration::from_secs(10)).is_ok());
    assert!(reached, "{}:{} was not reached", OUT_THERE.0, OUT_THERE.1);
    waiting("the guard's refusals");
    // None of the host's services, at its loopback or its own address, by any of their names:
    // each is refused when it is asked for.
    let (streams, datagrams) = Services::heard(&std::env::var(HOST_SERVICES).unwrap());
    let mapped = |at: SocketAddr| match at.ip() {
        IpAddr::V4(ip) => Some(SocketAddr::new(IpAddr::V6(ip.to_ipv6_mapped()), at.port())),
        IpAddr::V6(_) => None,
    };
    for at in streams
        .iter()
        .copied()
        .chain(streams.iter().copied().filter_map(mapped))
    {
        let began = Instant::now();
        let result = TcpStream::connect_timeout(&at, REACHED);
        assert!(
            refused_at_once(result, began),
            "the guest's connection to the host's {at} was not refused at once"
        );
    }
    for at in datagrams
        .iter()
        .copied()
        .chain(datagrams.iter().copied().filter_map(mapped))
    {
        let socket = if at.is_ipv4() {
            UdpSocket::bind("0.0.0.0:0").unwrap()
        } else {
            UdpSocket::bind("[::]:0").unwrap()
        };
        let began = Instant::now();
        let result = socket.send_to(b"from the guest", at);
        assert!(
            refused_at_once(result, began),
            "the guest's datagram to the host's {at} was not refused"
        );
    }
    waiting("the guest's sockets");
    // The host's programs reach the guest's sockets.
    let stream = TcpListener::bind("[::]:0").unwrap();
    let datagram = UdpSocket::bind("[::]:0").unwrap();
    println!(
        "{LISTENING} tcp={};udp={}",
        stream.local_addr().unwrap(),
        datagram.local_addr().unwrap()
    );
    std::io::stdout().flush().unwrap();
    waiting("the host to say how many it sent");
    let mut count = String::new();
    std::io::stdin().read_line(&mut count).unwrap();
    let (connections, asked) = count.trim().split_once(' ').expect("two counts");
    let connections: usize = connections.parse().expect("how often the host connected");
    let asked: usize = asked.parse().expect("how many the host sent");
    datagram.set_read_timeout(Some(REACHED)).unwrap();
    accepts_within(&stream, REACHED);
    waiting("the host's connections and datagrams");
    for _ in 0..connections {
        let _ = stream.accept().expect("the host's connection");
    }
    let mut all = Vec::new();
    for _ in 0..asked {
        let mut room = [0u8; 64];
        let (got, from) = datagram.recv_from(&mut room).expect("the host's datagram");
        assert_eq!(&room[..got], FROM_THE_HOST);
        all.push(from);
    }
    // Each of the host's programs is answered, at its loopback or its own address, also the first
    // of many that asked at the same time.
    for from in all {
        datagram
            .send_to(FROM_THE_GUEST, from)
            .unwrap_or_else(|why| panic!("the guest could not answer the host's {from}: {why}"));
    }
}

const NUMBER_TEST: &str = "fr49_a_contained_programs_number_is_the_one_its_connections_come_from";

/// Whether this is the run inside a container: the first process of its PID namespace.
fn is_inside() -> bool {
    std::process::id() == 1
}

const FOLDERS_TEST: &str =
    "x_fr21_a_running_container_is_let_into_a_folder_and_nobody_through_what_holds_it";
/// The folder whose folders come and go, for the run inside.
const ABOVE: &str = "DSX_TEST_FOLDERS_ABOVE";
/// How a line of the run inside begins that answers.
const ANSWERS: &str = "dsx-test-answers";

/// Whether the folder's file can be read and one made there.
fn reaches(folder: &Path) -> bool {
    std::fs::read(folder.join("theirs")).is_ok() && std::fs::write(folder.join("ours"), "x").is_ok()
}

/// Says of each folder that is asked whether it is reached, and tries every other way there.
fn inside_folders(above: &Path) {
    // Nothing leads to what holds the host's folder: it cannot be opened, listed, looked at or
    // entered, by a path or by way of a process's root or mounts.
    for held in ["/.held-folders", "/proc/self/root/.held-folders"].map(PathBuf::from) {
        assert!(std::fs::read_dir(&held).is_err(), "what is held was listed");
        for part in [
            "host",
            "host/a",
            "host/a/theirs",
            "host/hidden/theirs",
            "places",
        ] {
            let part = held.join(part);
            assert!(std::fs::metadata(&part).is_err(), "{part:?} was seen");
            assert!(std::fs::File::open(&part).is_err(), "{part:?} was opened");
        }
        let at = CString::new(held.to_str().unwrap()).unwrap();
        // SAFETY: a string that ends in a zero byte, and plain values.
        unsafe {
            assert_ne!(libc::chdir(at.as_ptr()), 0, "what is held was entered");
            // It is the owner's own folder here, whose mode is more than the owner may change.
            libc::chmod(at.as_ptr(), 0o700);
        }
        assert!(std::fs::metadata(held.join("host/hidden")).is_err());
    }
    // Nor is what is shown there changed from inside.
    assert!(std::fs::create_dir(above.join("own")).is_err());
    for name in std::io::stdin().lines() {
        let names: Vec<String> = std::fs::read_dir(above)
            .map(|found| found.map(|one| one.unwrap().file_name().into_string().unwrap()))
            .unwrap()
            .collect();
        let reached = reaches(&above.join(name.unwrap()));
        println!("{ANSWERS} {reached} {}", names.join(","));
    }
}

/// What a container is let into while it runs, and that the folder its folders come from leads the
/// programs inside nowhere: they reach what is let in, and no other container has any of it.
#[test]
fn x_fr21_a_running_container_is_let_into_a_folder_and_nobody_through_what_holds_it() {
    if is_inside() {
        return match std::env::var_os(ABOVE) {
            Some(above) => inside_folders(Path::new(&above)),
            None => assert!(std::fs::symlink_metadata("/.held-folders").is_err()),
        };
    }
    let _bound = bound(LOCAL_LIMIT);
    let above = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("contain-above");
    let _ = std::fs::remove_dir_all(&above);
    let folder = |name: &str| above.join(name);
    for name in ["first", "a", "hidden"] {
        std::fs::create_dir_all(folder(name)).unwrap();
        std::fs::write(folder(name).join("theirs"), "the user's").unwrap();
    }
    let above = std::fs::canonicalize(&above).unwrap();
    let program = std::env::current_exe().unwrap();
    let arguments = [FOLDERS_TEST, "--exact", "--nocapture", "--test-threads=1"];
    // Another container, as another user's is one, has no part of it.
    let other = Container::open("dsx-test-other").unwrap();
    waiting("the other container to start and end");
    assert_eq!(
        other.start(&program, &arguments).unwrap().wait().unwrap(),
        0
    );

    let container = Container::open("dsx-test-folders").unwrap();
    container.comes_and_goes(&above).unwrap();
    container.admit_writing(&above.join("first")).unwrap();
    std::env::set_var(ABOVE, &above);
    let ((input, mut asks), (output, written)) = (pipe(), pipe());
    waiting("the container to start");
    let run = (container.start_into(&program, &arguments, &input, &written))
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    std::env::remove_var(ABOVE);
    drop((input, written));
    let mut lines = BufReader::new(output).lines().map(Result::unwrap);
    let mut said = Vec::new();
    let mut answers = |name: &str| {
        waiting("the run inside to answer");
        writeln!(asks, "{name}").unwrap();
        for line in lines.by_ref() {
            if let Some((_, answer)) = line.split_once(ANSWERS) {
                let (reached, names) = answer.trim().split_once(' ').unwrap_or((answer.trim(), ""));
                let mut names: Vec<String> = names.split(',').map(str::to_owned).collect();
                names.sort();
                return (reached == "true", names.join(","));
            }
            said.push(line);
        }
        panic!("the run inside ended: {said:#?}");
    };
    let is = |reached: bool, names: &str| (reached, names.to_owned());
    assert_eq!(answers("first"), is(true, "first"));
    assert_eq!(answers("a"), is(false, "first"));
    container.let_in_now(&above.join("a")).unwrap();
    assert_eq!(answers("a"), is(true, "a,first"));
    // What it writes is the host's.
    assert_eq!(std::fs::read(above.join("a/ours")).unwrap(), b"x");
    assert_eq!(answers("hidden"), is(false, "a,first"));
    // One of the start goes as well, and a folder comes again under its name.
    container.let_out_now(&above.join("first")).unwrap();
    assert_eq!(answers("first"), is(false, "a"));
    container.let_out_now(&above.join("a")).unwrap();
    assert_eq!(answers("a"), is(false, ""));
    std::fs::rename(above.join("a"), above.join("moved")).unwrap();
    container.let_in_now(&above.join("moved")).unwrap();
    assert_eq!(answers("moved"), is(true, "moved"));
    // The host shows nothing from elsewhere in a container that runs, and says so.
    let elsewhere = container.let_in_now(above.parent().unwrap()).unwrap_err();
    assert_eq!(elsewhere.kind(), ErrorKind::Unsupported);
    drop(asks);
    waiting("the run inside to end");
    assert_eq!(run.wait().unwrap(), 0, "{said:#?}");
    std::fs::remove_dir_all(&above).unwrap();
}

/// The number of the process at the other end of `stream`, as this process sees it.
fn peer(stream: &UnixStream) -> u32 {
    let mut who = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: room of the size given.
    let asked = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::from_mut(&mut who).cast(),
            &mut length,
        )
    };
    assert_eq!(asked, 0);
    who.pid as u32
}

/// CI runs this as the runner's user, and as the host's administrator, whose container has a
/// first process of its own beside the program.
#[test]
fn fr49_a_contained_programs_number_is_the_one_its_connections_come_from() {
    // Deeper than a socket's address holds, wherever the checkout is.
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("contain-number")
        .join("deep".repeat(30));
    let place = folder.join("place");
    if is_inside() {
        let mut stream = socket_path::connect(&place).expect("the host's program was not reached");
        // Kept until the run outside looked.
        let _ = stream.read(&mut [0]);
        return;
    }
    let _bound = bound(LOCAL_LIMIT);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let listener = socket_path::bind(&place).unwrap();
    let all = std::fs::Permissions::from_mode(0o777);
    std::fs::set_permissions(&place, all).unwrap();
    let container = match std::env::var("SUDO_USER") {
        Ok(user) => Container::open_for("dsx-test-number", &user).unwrap(),
        Err(_) => Container::open("dsx-test-number").unwrap(),
    };
    container.admit(&folder).unwrap();
    waiting("the container to start");
    let run = container
        .start(
            &std::env::current_exe().unwrap(),
            &[NUMBER_TEST, "--exact", "--nocapture", "--test-threads=1"],
        )
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    waiting("the run inside to connect");
    let (stream, _) = listener.accept().unwrap();
    assert_eq!(peer(&stream), run.id());
    drop(stream);
    waiting("the run inside to end");
    assert_eq!(run.wait().unwrap(), 0, "the run inside failed");
}

/// A container is a copy of the program that starts it until it runs a program of its own, and
/// so holds what another one that is started meanwhile waits on.
#[test]
fn fr49_containers_started_at_the_same_time_all_start() {
    if is_inside() {
        return;
    }
    const TOGETHER: usize = 4;
    let _bound = bound(LOCAL_LIMIT);
    let program = std::env::current_exe().unwrap();
    let containers: Vec<Container> = (0..TOGETHER)
        .map(|which| {
            let name = format!("dsx-test-at-once-{which}");
            match std::env::var("SUDO_USER") {
                Ok(user) => Container::open_for(&name, &user).unwrap(),
                Err(_) => Container::open(&name).unwrap(),
            }
        })
        .collect();
    waiting("the containers started at the same time to start and end");
    let together = Barrier::new(TOGETHER);
    std::thread::scope(|scope| {
        for container in &containers {
            scope.spawn(|| {
                for _ in 0..8 {
                    together.wait();
                    let run = container
                        .start(&program, &[AT_ONCE_TEST, "--exact", "--test-threads=1"])
                        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
                    assert_eq!(run.wait().unwrap(), 0, "the run inside failed");
                }
            });
        }
    });
}

const BUSY_TEST: &str = "fr49_a_container_starts_while_other_threads_allocate_and_come_and_go";

/// The container's process is a copy of the starter with the starting thread alone, so a lock of
/// the C library that another thread held at that moment is never let go in it.
#[test]
fn fr49_a_container_starts_while_other_threads_allocate_and_come_and_go() {
    if is_inside() {
        return;
    }
    const STARTS: usize = 24;
    let _bound = bound(LOCAL_LIMIT);
    let program = std::env::current_exe().unwrap();
    let container = match std::env::var("SUDO_USER") {
        Ok(user) => Container::open_for("dsx-test-busy", &user).unwrap(),
        Err(_) => Container::open("dsx-test-busy").unwrap(),
    };
    waiting("the containers started beside busy threads to start and end");
    let busy = AtomicBool::new(true);
    let ends = Ends(&busy);
    let cores = std::thread::available_parallelism().map_or(4, |cores| cores.get().max(4));
    std::thread::scope(|scope| {
        // Ends the threads below also where a start fails, which the scope waits for.
        let _ends = ends;
        for _ in 0..cores {
            scope.spawn(|| {
                // Past what a thread keeps for itself and below what is mapped on its own, so
                // each of these takes the lock of an arena.
                for size in (8..64).map(|kib| kib * 1024).cycle() {
                    if !busy.load(Ordering::Relaxed) {
                        break;
                    }
                    let first = std::hint::black_box(Vec::<u8>::with_capacity(size));
                    let second = std::hint::black_box(Vec::<u8>::with_capacity(size / 2));
                    drop((first, second));
                }
            });
        }
        scope.spawn(|| {
            // The lock of the C library's list of threads.
            while busy.load(Ordering::Relaxed) {
                std::thread::spawn(|| ()).join().unwrap();
            }
        });
        for _ in 0..STARTS {
            let run = container
                .start(&program, &[BUSY_TEST, "--exact", "--test-threads=1"])
                .unwrap_or_else(|why| panic!("the container did not start: {why}"));
            assert_eq!(run.wait().unwrap(), 0, "the run inside failed");
        }
    });
}

/// Says that it is over when it is dropped.
struct Ends<'a>(&'a AtomicBool);

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

const HUNG_TEST: &str = "fr49_a_program_that_does_not_end_by_itself_is_ended_by_the_service";
/// What the hung program writes once it runs.
const HANGS: &str = "dsx-test-hangs";

/// What DSA's service may do on a Linux host: the capabilities its unit leaves it, by the host's
/// numbers. Neither another user's programs (`CAP_KILL`, 5) nor their memory (`CAP_SYS_PTRACE`,
/// 19) is among them.
const SERVICES_CAPABILITIES: [u32; 9] = [
    0,  // CAP_CHOWN
    1,  // CAP_DAC_OVERRIDE
    2,  // CAP_DAC_READ_SEARCH
    3,  // CAP_FOWNER
    6,  // CAP_SETGID
    7,  // CAP_SETUID
    12, // CAP_NET_ADMIN
    24, // CAP_SYS_RESOURCE
    39, // CAP_BPF
];

/// Leaves this thread, and those it starts, the service's capabilities alone.
fn become_the_service() {
    let mut words = [[0u32; 3]; 2];
    for capability in SERVICES_CAPABILITIES {
        let word = &mut words[capability as usize / 32];
        // The effective and the permitted ones; it hands none on to a program.
        word[0] |= 1 << (capability % 32);
        word[1] |= 1 << (capability % 32);
    }
    // The version with two words for each set, and this thread.
    let header = [0x2008_0522u32, 0];
    // SAFETY: a whole header and both words of each set.
    let done = unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), words.as_ptr()) };
    assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
}

/// The service runs as the host's administrator without the right to end another user's programs,
/// and the program inside is the user's. One that hangs is still ended, and the next one starts.
#[test]
fn fr49_a_program_that_does_not_end_by_itself_is_ended_by_the_service() {
    if is_inside() {
        println!("{HANGS}");
        loop {
            std::thread::park();
        }
    }
    // SAFETY: a plain call.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("{HUNG_TEST} needs the host's administrator (sudo): not run");
        return;
    }
    let _bound = bound(LOCAL_LIMIT);
    let user = std::env::var("SUDO_USER")
        .expect("run by sudo, which says whose container this is (SUDO_USER)");
    become_the_service();
    let container = Container::open_for("dsx-test-hung", &user).unwrap();
    let start = || {
        let (input, to_inside) = pipe();
        let (from_inside, output) = pipe();
        waiting("the container to start");
        let run = container
            .start_into(
                &std::env::current_exe().unwrap(),
                &[HUNG_TEST, "--exact", "--nocapture", "--test-threads=1"],
                &input,
                &output,
            )
            .unwrap_or_else(|why| panic!("the container did not start: {why}"));
        drop((input, output));
        waiting("the program to run");
        let mut lines = BufReader::new(from_inside).lines();
        assert!(lines.any(|line| line.unwrap().contains(HANGS)));
        // As itself, the service may not even ask whether it could.
        // SAFETY: a plain call that sends nothing.
        let refused = unsafe { libc::kill(run.id() as libc::pid_t, 0) } != 0;
        let why = std::io::Error::last_os_error();
        assert!(
            refused && why.raw_os_error() == Some(libc::EPERM),
            "the service may signal the user's program by itself, so this shows nothing"
        );
        (run, lines, to_inside)
    };

    let (run, mut lines, _input) = start();
    run.end().unwrap();
    waiting("the ended program to be gone");
    run.wait().unwrap();
    // Its output ends once nothing of it runs any more.
    assert!(lines.all(|line| line.is_ok()));
    // One that has ended already is ended.
    run.end().unwrap();

    // The next one starts, and letting go of it ends it too.
    let (run, mut lines, _input) = start();
    waiting("the program that was let go of to be gone");
    drop(run);
    assert!(lines.all(|line| line.is_ok()));
    // The thread is the service's again, and not the user's.
    // SAFETY: plain calls.
    assert_eq!(unsafe { (libc::geteuid(), libc::getegid()) }, (0, 0));
}

const FELL_TEST: &str = "fr49_fr21_a_program_that_fell_is_written_down_and_ended_by_the_service";
/// What the program of that test writes, with the number of the one it started, by its own numbers.
const FELL: &str = "dsx-test-fell";
/// Set for the program that one starts.
const STARTED: &str = "DSX_TEST_STARTED_INSIDE";

/// A guest's program that cannot go on, and the kernel's, are written down and ended by a service
/// that may do neither to the programs of another user as itself.
#[test]
fn fr49_fr21_a_program_that_fell_is_written_down_and_ended_by_the_service() {
    use dsx_process::crash::Fallen;
    let was_started = std::env::var_os(STARTED).is_some();
    if is_inside() || was_started {
        if !was_started {
            let mut started = std::process::Command::new(std::env::current_exe().unwrap())
                .args([FELL_TEST, "--exact", "--nocapture", "--test-threads=1"])
                .env(STARTED, "1")
                .spawn()
                .unwrap();
            println!("{FELL} {}", started.id());
            started.wait().unwrap();
            println!("{FELL} 0");
        }
        loop {
            std::thread::park();
        }
    }
    // SAFETY: a plain call.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("{FELL_TEST} needs the host's administrator (sudo): not run");
        return;
    }
    let _bound = bound(LOCAL_LIMIT);
    let user = std::env::var("SUDO_USER")
        .expect("run by sudo, which says whose container this is (SUDO_USER)");
    become_the_service();
    let container = Container::open_for("dsx-test-fell", &user).unwrap();
    let program = std::env::current_exe().unwrap();
    // The one inside starts it again.
    container.admit(program.parent().unwrap()).unwrap();
    let (input, _to_inside) = pipe();
    let (from_inside, output) = pipe();
    waiting("the container to start");
    let run = container
        .start_into(
            &program,
            &[FELL_TEST, "--exact", "--nocapture", "--test-threads=1"],
            &input,
            &output,
        )
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    drop((input, output));
    let mut lines = BufReader::new(from_inside).lines();
    let mut said = || {
        lines
            .by_ref()
            .find_map(|line| {
                let line = line.unwrap();
                let (_, number) = line.split_once(FELL)?;
                number.trim().parse::<u32>().ok()
            })
            .expect("the program says a number")
    };
    waiting("the program to start another");
    let started = said();
    assert!(
        File::open(format!("/proc/{}/mem", run.id())).is_err(),
        "the service may look into the user's program by itself, so this shows nothing"
    );

    let place = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("contain-linux-fell");
    let written_down = |fallen: &Fallen| {
        let file = File::create(&place).unwrap();
        fallen.dump(&run, &file).unwrap();
        drop(file);
        let core = std::fs::read(&place).unwrap();
        std::fs::remove_file(&place).unwrap();
        assert!(core.starts_with(b"\x7fELF"));
        // Its notes, and a piece of memory for the stack of a thread at least.
        let parts = u16::from_le_bytes([core[56], core[57]]);
        assert!(parts >= 2, "{parts} parts, {} bytes", core.len());
    };
    let guest = Fallen {
        kernel: false,
        process: started,
        thread: started,
        code: 1,
        exception: 0,
        stack: 0,
    };
    written_down(&guest);
    guest.end(&run).unwrap();
    waiting("the program that was started inside to be gone");
    assert_eq!(said(), 0, "the first one goes on");

    // Its own number is the one it has inside, which its dump does not need.
    let kernel = Fallen {
        kernel: true,
        ..guest
    };
    written_down(&kernel);
    kernel.end(&run).unwrap();
    waiting("the ended program to be gone");
    run.wait().unwrap();
    // The thread is the service's again, and not the user's.
    // SAFETY: plain calls.
    assert_eq!(unsafe { (libc::geteuid(), libc::getegid()) }, (0, 0));
}

const SESSION_TEST: &str = "fr49_a_user_who_signs_in_again_has_their_new_session_in_the_container";
/// Set for the run that has a mount namespace of its own, where it signs the user in and out.
const SIGNING: &str = "DSX_TEST_SIGNING_IN";
const SESSION_CONTAINER: &str = "dsx-test-session";
/// What the run inside says before each word of what it saw.
const SAW: &str = "dsx-test-saw ";
const SETTINGS: &str = "what the user's program keeps";

/// Makes `/run/user/<uid>` as the host does when a user signs in: a file system of its own. Its
/// bus greets each connection with `greeting`. A socket the container has no use for is there
/// too, and the proxy settings a program of the user's keeps.
fn sign_in(uid: u32, gid: u32, greeting: &'static str) {
    let folder = PathBuf::from(format!("/run/user/{uid}"));
    std::fs::create_dir_all(&folder).unwrap();
    let at = CString::new(folder.to_str().unwrap()).unwrap();
    let options = CString::new(format!("mode=0700,uid={uid},gid={gid}")).unwrap();
    // SAFETY: strings that end in a zero byte.
    let mounted = unsafe {
        libc::mount(
            c"tmpfs".as_ptr(),
            at.as_ptr(),
            c"tmpfs".as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV,
            options.as_ptr().cast(),
        )
    };
    assert_eq!(mounted, 0, "{}", std::io::Error::last_os_error());
    let theirs = |path: &Path| std::os::unix::fs::chown(path, Some(uid), Some(gid)).unwrap();
    let kept = folder.join(format!("dsx-proxy-{SESSION_CONTAINER}"));
    std::fs::create_dir(&kept).unwrap();
    std::fs::write(kept.join("settings"), SETTINGS).unwrap();
    theirs(&kept);
    theirs(&kept.join("settings"));
    for name in ["other", "bus"] {
        let listener = UnixListener::bind(folder.join(name)).unwrap();
        theirs(&folder.join(name));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let _ = stream.unwrap().write_all(greeting.as_bytes());
            }
        });
    }
}

/// Takes the file system at `/run/user/<uid>` away, as the host does once the user signed out. The
/// folder it was at stays, empty, so that the mounts alone say that the session ended and that the
/// next one began: a folder made anew would say so too, but it may be looked at before the new
/// session's file system is there.
fn sign_out(uid: u32) {
    let at = CString::new(format!("/run/user/{uid}")).unwrap();
    // SAFETY: a string that ends in a zero byte.
    assert_eq!(unsafe { libc::umount2(at.as_ptr(), libc::MNT_DETACH) }, 0);
}

/// The container of a user that the host's administrator starts has that user's session, also
/// the one they begin after signing out, and nothing of it but its parts.
#[test]
fn fr49_a_user_who_signs_in_again_has_their_new_session_in_the_container() {
    if is_inside() {
        return inside_session();
    }
    // SAFETY: a plain call.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("{SESSION_TEST} needs the host's administrator (sudo): not run");
        return;
    }
    let arguments = [SESSION_TEST, "--exact", "--nocapture", "--test-threads=1"];
    let program = std::env::current_exe().unwrap();
    if std::env::var_os(SIGNING).is_none() {
        // A process of its own: the thread that follows the session has to be in the mount
        // namespace the user is signed in in, which is never the host's.
        let run = std::process::Command::new(&program)
            .args(arguments)
            .env(SIGNING, "1")
            .status()
            .unwrap();
        assert!(run.success());
        return;
    }
    let _bound = bound(OUTSIDE_LIMIT);
    let user = std::env::var("SUDO_USER")
        .expect("run by sudo, which says whose container this is (SUDO_USER)");
    let id = |name: &str| std::env::var(name).unwrap().parse::<u32>().unwrap();
    let (uid, gid) = (id("SUDO_UID"), id("SUDO_GID"));
    std::fs::create_dir_all("/run/user").unwrap();
    let none = std::ptr::null::<libc::c_char>();
    // SAFETY: plain calls about this thread's namespace, with strings that end in a zero byte.
    // What it mounts reaches no mount of the host's, and does reach the container's.
    unsafe {
        assert_eq!(libc::unshare(libc::CLONE_NEWNS), 0);
        for how in [libc::MS_SLAVE, libc::MS_SHARED] {
            let how = libc::MS_REC | how;
            let done = libc::mount(none, c"/".as_ptr(), none, how, std::ptr::null());
            assert_eq!(done, 0);
        }
        let done = libc::mount(
            c"tmpfs".as_ptr(),
            c"/run/user".as_ptr(),
            c"tmpfs".as_ptr(),
            0,
            c"mode=0755".as_ptr().cast(),
        );
        assert_eq!(done, 0);
    }
    sign_in(uid, gid, "first");
    let (input, _to_inside) = pipe();
    let (from_inside, output) = pipe();
    let container = Container::open_for(SESSION_CONTAINER, &user).unwrap();
    waiting("the container to start");
    let run = container
        .start_into(&program, &arguments, &input, &output)
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    drop((input, output));
    waiting("the run inside to see the user's session");
    for line in BufReader::new(from_inside).lines() {
        let line = line.unwrap();
        eprintln!("inside: {line}");
        match line.split_once(SAW).map(|(_, saw)| saw) {
            Some("first") => {
                waiting("the run inside to see that the user signed out");
                sign_out(uid);
            }
            Some("nothing") => {
                waiting("the run inside to see the user's next session");
                sign_in(uid, gid, "second");
            }
            _ => {}
        }
    }
    assert_eq!(run.wait().unwrap(), 0, "the run inside failed");
}

fn inside_session() {
    let _bound = bound(INSIDE_LIMIT);
    // SAFETY: a plain call.
    let uid = unsafe { libc::geteuid() };
    let folder = PathBuf::from(format!("/run/user/{uid}"));
    assert_eq!(std::env::var_os("XDG_RUNTIME_DIR").unwrap(), folder);
    let bus = format!("unix:path=/run/user/{uid}/bus");
    assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), bus);
    assert_ne!(std::env::var("USER").unwrap(), "root");
    // The host shows each change in a moment of its own. The bound ends a run that never sees it.
    let until = |what: &'static str, seen: &dyn Fn() -> bool| {
        waiting(what);
        while !seen() {
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let greets = |greeting: &str| {
        let Ok(mut stream) = UnixStream::connect(folder.join("bus")) else {
            return false;
        };
        let mut said = String::new();
        stream.read_to_string(&mut said).is_ok() && said == greeting
    };
    let settings = PathBuf::from(std::env::var_os("DSX_PROXY_SETTINGS").unwrap());
    let kept = || std::fs::read_to_string(&settings).is_ok_and(|text| text == SETTINGS);
    let alone = || {
        assert!(
            UnixStream::connect(folder.join("other")).is_err(),
            "a socket of the session was reached that is no part of the container's"
        );
        let held = PathBuf::from(format!("/.host-sessions/users/{uid}/other"));
        assert_eq!(
            UnixStream::connect(held).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert!(
            std::fs::write(&settings, "from inside").is_err(),
            "the settings were written"
        );
    };
    until("the first session", &|| greets("first") && kept());
    alone();
    println!("{SAW}first");
    until("the end of the session", &|| {
        !folder.join("bus").exists() && !settings.exists()
    });
    println!("{SAW}nothing");
    until("the next session", &|| greets("second") && kept());
    alone();
    println!("{SAW}second");
}
