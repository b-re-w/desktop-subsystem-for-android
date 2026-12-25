//! Listeners at the host's localhost for the guest's servers, which a process outside the container
//! makes.
//!
//! Windows drops what comes over 127.0.0.1 and ::1 from a program outside a container to a socket
//! that one inside made. So the process that started the container ([`Listeners`]) makes a listener
//! there, and hands it to the kernel's process inside ([`opens`]), which takes who comes itself:
//! nothing of a connection goes through here. It is handed in once it listens, as one that does not
//! can still connect, and to the host that is a program outside, which reaches every program of the
//! host. For the same reason no socket for datagrams is made here ([`dsx_kernel::localhost`]).
//!
//! What crosses the pipe is written lowest byte first. A request is the number of the address, whether
//! the guest has the port there alone, and the port in two bytes; the answer is the kernel's error
//! number in four. After a 0 the listener follows as Windows describes a socket for another process,
//! and one byte back says that it was opened. One connection is for one process.

use crate::beside::{self, Beside, Pipe, Whose};
use crate::contain::Container;
use crate::socket::HostSocket;
use dsx_kernel::localhost::Opens;
use dsx_syscall::channel::Socket as Kind;
use std::fs::File;
use std::io::{Error, Read, Result, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
use windows_sys::Win32::Networking::WinSock::{
    bind, closesocket, listen, setsockopt, WSADuplicateSocketW, WSAGetLastError, WSASocketW,
    AF_INET, AF_INET6, FROM_PROTOCOL_INFO, IN6_ADDR, IN6_ADDR_0, INVALID_SOCKET, IN_ADDR,
    IN_ADDR_0, IPPROTO_IPV6, IPV6_V6ONLY, SOCKADDR_IN, SOCKADDR_IN6, SOCKET, SOMAXCONN, WSAEACCES,
    WSAEADDRINUSE, WSAEADDRNOTAVAIL, WSAPROTOCOL_INFOW, WSA_FLAG_OVERLAPPED,
};

/// What the pipe is called.
const SERVICE: &str = "localhost";

/// What the host's calls for sockets need, with what they load the first time.
const STACK: usize = 256 << 10;

/// The addresses, by their numbers in a request.
const PLACES: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];

/// The kernel's error numbers: for an address another has (`EADDRINUSE`), for one the host has not
/// (`EADDRNOTAVAIL`), for a request that makes no sense (`EINVAL`), and for what the guest has no
/// word for (`EIO`).
const IN_USE: i32 = 98;
const NOT_HERE: i32 = 99;
const INVALID: i32 = 22;
const OTHER: i32 = 5;

/// How long the host's description of a socket for another process is.
const DESCRIBED: usize = size_of::<WSAPROTOCOL_INFOW>();

/// Makes listeners for the kernel's process in a container, for as long as it is kept.
pub struct Listeners {
    _beside: Beside,
}

impl Listeners {
    /// Begins for `container`, as whom its programs run as.
    pub fn start(container: &Container) -> Result<Self> {
        let serve: beside::Serve = Arc::new(|pipe| {
            // The process is gone, or says what makes no sense.
            let _ = serve(pipe);
        });
        Ok(Self {
            _beside: Beside::start(container, SERVICE, Whose::Kernels, STACK, serve)?,
        })
    }
}

/// Answers one process until it closes the pipe.
fn serve(pipe: &mut Pipe) -> Result<()> {
    let client = pipe.client()?;
    loop {
        let mut asked = [0; 4];
        pipe.read_exact(&mut asked)?;
        let [place, alone, port @ ..] = asked;
        let port = u16::from_le_bytes(port);
        let made = match PLACES.get(usize::from(place)) {
            Some(ip) if port != 0 => listens(SocketAddr::new(*ip, port), alone != 0),
            _ => Err(INVALID),
        };
        match made.and_then(|socket| Ok((describe(&socket, client)?, socket))) {
            Ok((described, _socket)) => {
                let mut answer = [0; 4 + DESCRIBED];
                answer[4..].copy_from_slice(&described);
                pipe.write_all(&answer)?;
                // It closes here once the other process has it.
                pipe.read_exact(&mut [0])?;
            }
            Err(error) => pipe.write_all(&error.to_le_bytes())?,
        }
    }
}

/// The kernel's error number for what the last call about sockets said.
fn last_error() -> i32 {
    // SAFETY: the call only answers.
    match unsafe { WSAGetLastError() } {
        // The host says the second of a port that another program does not share.
        WSAEADDRINUSE | WSAEACCES => IN_USE,
        WSAEADDRNOTAVAIL => NOT_HERE,
        _ => OTHER,
    }
}

/// A socket that has the address `at`, and does not listen.
fn at(at: SocketAddr) -> std::result::Result<HostSocket, i32> {
    let socket = HostSocket::new(Kind {
        ipv6: at.is_ipv6(),
        datagrams: false,
        echoes: false,
    })
    .map_err(|_| OTHER)?;
    let port = at.port().to_be();
    let done = match at.ip() {
        IpAddr::V4(ip) => {
            let place = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: port,
                sin_addr: IN_ADDR {
                    S_un: IN_ADDR_0 {
                        S_addr: u32::from_ne_bytes(ip.octets()),
                    },
                },
                sin_zero: [0; 8],
            };
            let length = size_of_val(&place) as i32;
            // SAFETY: an open socket, and an address as long as is said.
            unsafe { bind(socket.handle(), (&raw const place).cast(), length) }
        }
        IpAddr::V6(ip) => {
            let place = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: port,
                sin6_addr: IN6_ADDR {
                    u: IN6_ADDR_0 { Byte: ip.octets() },
                },
                ..Default::default()
            };
            let alone = 1u32;
            // SAFETY: an open socket, and a value and an address as long as is said.
            unsafe {
                match setsockopt(
                    socket.handle(),
                    IPPROTO_IPV6,
                    IPV6_V6ONLY,
                    (&raw const alone).cast(),
                    size_of_val(&alone) as i32,
                ) {
                    0 => bind(
                        socket.handle(),
                        (&raw const place).cast(),
                        size_of_val(&place) as i32,
                    ),
                    error => error,
                }
            }
        }
    };
    match done {
        0 => Ok(socket),
        _ => Err(last_error()),
    }
}

/// A socket that listens at `place`. Windows gives a program an address of a port that another
/// program of the same user has at every address, and who connects there reaches the new one. With
/// `alone` that is looked at: nobody else has every address of the port when this can have them for
/// a moment. It listens at none of them, so the host's firewall has nothing to ask the user.
fn listens(place: SocketAddr, alone: bool) -> std::result::Result<HostSocket, i32> {
    let socket = at(place)?;
    if alone {
        let every: IpAddr = match place.ip() {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        at(SocketAddr::new(every, place.port()))?;
    }
    // SAFETY: an open socket.
    match unsafe { listen(socket.handle(), SOMAXCONN as i32) } {
        0 => Ok(socket),
        _ => Err(last_error()),
    }
}

/// Describes `socket` for the process `client`.
fn describe(socket: &HostSocket, client: u32) -> std::result::Result<[u8; DESCRIBED], i32> {
    // SAFETY: zeros are a description of nothing, which the call writes.
    let mut about: WSAPROTOCOL_INFOW = unsafe { std::mem::zeroed() };
    // SAFETY: an open socket, and room for what is written.
    if unsafe { WSADuplicateSocketW(socket.handle(), client, &mut about) } != 0 {
        return Err(last_error());
    }
    // SAFETY: the bytes of a plain structure without gaps, as long as the array is.
    Ok(unsafe { std::mem::transmute::<WSAPROTOCOL_INFOW, [u8; DESCRIBED]>(about) })
}

/// Who makes this process's listeners at localhost: the process beside its container, or this one
/// when it is in none.
pub fn opens() -> Arc<dyn Opens> {
    match beside::container() {
        Some(container) => Arc::new(Asks {
            container,
            pipe: Mutex::new(None),
        }),
        None => Arc::new(Own),
    }
}

/// This process makes them.
struct Own;

impl Opens for Own {
    fn open(&self, at: SocketAddr, alone: bool) -> std::result::Result<usize, i32> {
        let socket = std::mem::ManuallyDrop::new(listens(at, alone)?);
        Ok(socket.handle())
    }
}

/// Asks the process beside the container. The pipe is opened for the first request and kept.
struct Asks {
    container: String,
    pipe: Mutex<Option<File>>,
}

impl Opens for Asks {
    fn open(&self, at: SocketAddr, alone: bool) -> std::result::Result<usize, i32> {
        let place = (PLACES.iter().position(|ip| *ip == at.ip())).ok_or(NOT_HERE)?;
        let mut pipe = self.pipe.lock().unwrap_or_else(|held| held.into_inner());
        let mut talk = || {
            let pipe = match &mut *pipe {
                Some(pipe) => pipe,
                none => none.insert(beside::open(SERVICE, &self.container)?),
            };
            let [low, high] = at.port().to_le_bytes();
            pipe.write_all(&[place as u8, alone.into(), low, high])?;
            let mut error = [0; 4];
            pipe.read_exact(&mut error)?;
            Ok(match i32::from_le_bytes(error) {
                0 => {
                    let mut described = [0; DESCRIBED];
                    pipe.read_exact(&mut described)?;
                    let socket = open(described);
                    // The other process closes its own now, also when this one could not open it.
                    pipe.write_all(&[0])?;
                    Ok(socket?)
                }
                error => Err(error),
            })
        };
        talk().unwrap_or_else(|why: Error| {
            eprintln!("no listener at localhost could be asked for: {why}");
            Err(OTHER)
        })
    }
}

/// Opens the socket that was described for this process, as the caller's own, which no program that
/// is started from here on inherits. Windows does not heed the flag for that when it is given a
/// description, so it is said again.
fn open(described: [u8; DESCRIBED]) -> Result<usize> {
    // The host's sockets are ready for use once this process made one.
    drop(HostSocket::new(Kind {
        ipv6: false,
        datagrams: false,
        echoes: false,
    })?);
    // SAFETY: numbers and characters alone, which any bytes are.
    let about: WSAPROTOCOL_INFOW = unsafe { std::mem::transmute(described) };
    let any = FROM_PROTOCOL_INFO;
    // SAFETY: the description is read during the call.
    let socket: SOCKET = unsafe { WSASocketW(any, any, any, &about, 0, WSA_FLAG_OVERLAPPED) };
    if socket == INVALID_SOCKET {
        // SAFETY: nothing was called since.
        let why = unsafe { WSAGetLastError() };
        return Err(Error::from_raw_os_error(why));
    }
    // SAFETY: the socket was just opened, and is closed once when it is not returned.
    unsafe {
        if SetHandleInformation(socket as HANDLE, HANDLE_FLAG_INHERIT, 0) == 0 {
            let why = Error::last_os_error();
            closesocket(socket);
            return Err(why);
        }
    }
    Ok(socket)
}
