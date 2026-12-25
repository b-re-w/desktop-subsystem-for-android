//! The sockets that a guest's host process makes for the kernel's process on macOS. The host keeps
//! whether a socket's calls wait, and how long its close does, in the socket itself, so whoever
//! else has it decides that for the kernel's process too, at any moment. So the kernel's process
//! uses one only when nobody else has it, and lets go of the others without waiting.
//!
//! The guest process here is this test's own program, started again, which hands sockets over as
//! [`Manner`] says: no compartment is needed, so it runs on a Mac without a hypervisor too.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use dsx_memory::{Pool, PAGE};
use dsx_process::contain::Container;
use dsx_process::guests::Process;
use dsx_process::kernel::{Guest, CHANNEL, FILES_SOCKET, HAND_SOCKET};
use dsx_syscall::channel::Socket;
use dsx_syscall::{Channel, Reply, Request};
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

const TEST: &str = "nfr5_a_guest_process_cannot_have_the_kernel_wait_on_a_socket_on_macos";
/// Set for the guest process: what it does.
const MANNER: &str = "DSX_TEST_MANNER";
/// Set for the guest process that connects: where to.
const TO: &str = "DSX_TEST_TO";
/// Set for the run of this test in a container.
const INSIDE: &str = "DSX_TEST_IN_SANDBOX";

/// How long a close waits that the guest process had wait.
const LINGER: Duration = Duration::from_secs(60);
/// Far less, and far more than a close that does not wait takes.
const SOON: Duration = Duration::from_secs(20);

/// `SO_LINGER` in seconds (`<sys/socket.h>`): macOS counts the other in hundredths.
const SO_LINGER_SEC: libc::c_int = 0x1080;

const TCP: Socket = Socket {
    ipv6: false,
    datagrams: false,
    echoes: false,
};

/// How the guest process hands a socket over.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Manner {
    /// As it is written to: it closes its own when the kernel's process says so.
    Honest,
    /// It has the socket's calls and its close wait before that.
    Lingers,
    /// It does not close its own.
    Keeps,
    /// It closes its own, and has another in a message to itself.
    Hides,
    /// It sends two for one.
    Two,
    /// It leaves connected sockets, whose close waits, on both lines to the kernel's process.
    Leaves,
}

const MANNERS: [Manner; 6] = [
    Manner::Honest,
    Manner::Lingers,
    Manner::Keeps,
    Manner::Hides,
    Manner::Two,
    Manner::Leaves,
];

/// Sends one byte with `fds` over the Unix socket `socket`.
fn send(socket: RawFd, fds: &[RawFd]) {
    let byte = [0u8];
    let mut part = libc::iovec {
        iov_base: byte.as_ptr().cast_mut().cast(),
        iov_len: 1,
    };
    let mut control = [0u64; 8];
    let length = size_of_val(fds) as u32;
    // SAFETY: a zeroed message is valid; what is set below points at this frame's own room, which
    // holds a header with a few descriptors.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(length);
        assert!(message.msg_controllen as usize <= size_of_val(&control));
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(length);
        for (index, &fd) in fds.iter().enumerate() {
            let place = libc::CMSG_DATA(header).cast::<RawFd>().add(index);
            place.write_unaligned(fd);
        }
        let sent = libc::sendmsg(socket, &message, 0);
        assert_eq!(sent, 1, "{}", Error::last_os_error());
    }
}

/// Has the calls of `socket` wait, and its last close until the other side took everything.
fn has_it_wait(socket: RawFd) {
    let long = libc::linger {
        l_onoff: 1,
        l_linger: LINGER.as_secs() as libc::c_int,
    };
    // SAFETY: an open descriptor and a value of the size said.
    unsafe {
        let set = libc::setsockopt(
            socket,
            libc::SOL_SOCKET,
            SO_LINGER_SEC,
            std::ptr::from_ref(&long).cast(),
            size_of::<libc::linger>() as libc::socklen_t,
        );
        assert_eq!(set, 0, "{}", Error::last_os_error());
        assert_eq!(libc::fcntl(socket, libc::F_SETFL, 0), 0);
    }
}

/// Writes to `stream` until its other side, which reads nothing, has no more room.
fn fill(stream: &mut TcpStream) {
    stream.set_nonblocking(true).unwrap();
    let bytes = [0u8; 65536];
    loop {
        match stream.write(&bytes) {
            Ok(_) => {}
            Err(full) if full.kind() == ErrorKind::WouldBlock => return,
            Err(error) => panic!("{error}"),
        }
    }
}

fn tcp() -> OwnedFd {
    // SAFETY: plain values, and a descriptor made just now.
    unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        assert!(socket >= 0, "{}", Error::last_os_error());
        OwnedFd::from_raw_fd(socket)
    }
}

/// The guest process. It does not return.
fn acts(manner: Manner) -> ! {
    // It ends though the test did not end it.
    // SAFETY: a plain call.
    unsafe { libc::alarm(120) };
    // SAFETY: the descriptor the process was started with for this.
    let channel = unsafe { Channel::open([CHANNEL as usize, 0, 0], Channel::SPIN) }.unwrap();
    let mut own = Vec::new();
    let mut streams = Vec::new();
    let mut hidden = Vec::new();
    if manner == Manner::Leaves {
        let to: SocketAddr = std::env::var(TO).unwrap().parse().unwrap();
        for line in [HAND_SOCKET, FILES_SOCKET] {
            let mut stream = TcpStream::connect(to).unwrap();
            fill(&mut stream);
            has_it_wait(stream.as_raw_fd());
            send(line, &[stream.as_raw_fd()]);
            streams.push(stream);
        }
    }
    let mut request = Request::Start { place: 0 };
    while let Some(reply) = channel.request(request) {
        request = match reply {
            Reply::Socket(_) => {
                let socket = tcp();
                let fd = socket.as_raw_fd();
                if manner == Manner::Lingers {
                    has_it_wait(fd);
                }
                match manner {
                    Manner::Two => {
                        let another = tcp();
                        send(HAND_SOCKET, &[fd, another.as_raw_fd()]);
                        own.push(another);
                    }
                    _ => send(HAND_SOCKET, &[fd]),
                }
                own.push(socket);
                Request::Socket(Ok(0))
            }
            Reply::Apply => {
                if manner == Manner::Hides {
                    let (ours, theirs) = UnixStream::pair().unwrap();
                    send(ours.as_raw_fd(), &[own[0].as_raw_fd()]);
                    hidden.push((ours, theirs));
                }
                if manner != Manner::Keeps {
                    own.clear();
                }
                Request::Applied
            }
            _ => break,
        };
    }
    std::process::exit(0)
}

/// Starts the guest process that acts as `manner` says, up to its first word.
fn guest(manner: Manner) -> Guest {
    std::env::set_var(MANNER, format!("{manner:?}"));
    let pool = Arc::new(Pool::create(64 * PAGE).unwrap());
    pool.commit(0, 4 * PAGE).unwrap();
    let guest = Guest::start(&std::env::current_exe().unwrap(), &pool, 0, 1).unwrap();
    std::env::remove_var(MANNER);
    assert_eq!(guest.channel.next(), Some(Request::Start { place: 0 }));
    guest
}

/// Asks `guest` for a socket.
fn socket(guest: &Guest) -> std::io::Result<OwnedFd> {
    let socket = guest.socket(&guest.channel, TCP)?;
    // SAFETY: the caller's own now.
    Ok(unsafe { OwnedFd::from_raw_fd(socket as RawFd) })
}

/// What needs no connection, which the sandbox lets no program inside make to this computer.
fn hands_over() {
    for manner in [Manner::Honest, Manner::Lingers] {
        let guest = guest(manner);
        let socket = socket(&guest).unwrap_or_else(|why| panic!("{manner:?}: {why}"));
        // SAFETY: a plain query of an open descriptor.
        let flags = unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_GETFL) };
        assert_ne!(flags & libc::O_NONBLOCK, 0, "{manner:?}: its calls wait");
        // The thread goes on, and gives another.
        self::socket(&guest).unwrap();
        guest.channel.reply(Reply::End);
        assert!(guest.wait().unwrap().success(), "{manner:?}");
    }
    for manner in [Manner::Keeps, Manner::Hides, Manner::Two] {
        let guest = guest(manner);
        assert!(
            socket(&guest).is_err(),
            "{manner:?}: the kernel's process took a socket that another process can have wait"
        );
        assert!(!guest.wait().unwrap().success(), "{manner:?}: it goes on");
    }
}

/// Closes that would wait.
fn lets_go() {
    // It takes nobody and reads nothing, so everything sent to it stays with who sent it.
    let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let to = other.local_addr().unwrap();

    let honest = guest(Manner::Lingers);
    let socket = socket(&honest).unwrap();
    let SocketAddr::V4(at) = to else {
        unreachable!("an address of IPv4 was asked for")
    };
    // SAFETY: zeros are no address, which is filled; the call reads as much as is said.
    unsafe {
        let mut address: libc::sockaddr_in = std::mem::zeroed();
        address.sin_len = size_of::<libc::sockaddr_in>() as u8;
        address.sin_family = libc::AF_INET as libc::sa_family_t;
        address.sin_port = at.port().to_be();
        address.sin_addr.s_addr = u32::from_ne_bytes(at.ip().octets());
        let length = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let asked = libc::connect(
            socket.as_raw_fd(),
            std::ptr::from_ref(&address).cast(),
            length,
        );
        let error = Error::last_os_error();
        assert!(asked == 0 || error.raw_os_error() == Some(libc::EINPROGRESS));
        let mut made = libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        let soon = SOON.as_millis() as libc::c_int;
        assert_eq!(libc::poll(&mut made, 1, soon), 1);
    }
    let mut stream = TcpStream::from(socket);
    fill(&mut stream);
    let began = Instant::now();
    drop(stream);
    let took = began.elapsed();
    assert!(took < SOON, "the close waited for {took:?}");
    honest.channel.reply(Reply::End);
    honest.wait().unwrap();

    std::env::set_var(TO, to.to_string());
    let leaves = guest(Manner::Leaves);
    std::env::remove_var(TO);
    Process::end(&leaves);
    let began = Instant::now();
    // Everything of the process is let go of before this returns.
    leaves.wait().unwrap();
    let took = began.elapsed();
    assert!(took < SOON, "letting go of the process waited for {took:?}");
}

/// The host's sandbox, which the kernel's process and the guest processes run in, lets the
/// kernel's process make a socket its own.
fn in_the_sandbox() {
    let own = std::env::current_exe().unwrap();
    let container = Container::open("dsx-test-sockets").unwrap();
    container.admit(own.parent().unwrap()).unwrap();
    let (mut output, written) = UnixStream::pair().unwrap();
    let written = File::from(OwnedFd::from(written));
    std::env::set_var(INSIDE, "1");
    let run = container
        .start_into(
            &own,
            &["--exact", TEST, "--nocapture"],
            &File::open("/dev/null").unwrap(),
            &written,
        )
        .unwrap();
    std::env::remove_var(INSIDE);
    drop(written);
    let mut said = String::new();
    output.read_to_string(&mut said).unwrap();
    assert_eq!(run.wait().unwrap(), 0, "in the sandbox: {said}");
}

/// The only test of this program, so nothing else reads the environment meanwhile, and nothing else
/// starts a process that would have a copy of a socket for a moment.
#[test]
fn nfr5_a_guest_process_cannot_have_the_kernel_wait_on_a_socket_on_macos() {
    if let Ok(manner) = std::env::var(MANNER) {
        let known = MANNERS.into_iter().find(|it| format!("{it:?}") == manner);
        acts(known.unwrap());
    }
    hands_over();
    if std::env::var_os(INSIDE).is_none() {
        lets_go();
        in_the_sandbox();
    }
}
