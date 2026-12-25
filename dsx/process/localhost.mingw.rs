//! Listeners at the host's localhost for the guest's servers, and sockets for datagrams there, which a
//! process outside the container makes.
//!
//! Windows drops what comes over 127.0.0.1 and ::1 from a program outside a container to a socket
//! that one inside made. So the process that started the container ([`Listeners`]) makes a listener
//! there, and hands it to the kernel's process inside ([`opens`]), which takes who comes itself:
//! nothing of a connection goes through here. It is handed in once it listens, as one that does not
//! can still connect, and to the host that is a program outside, which reaches every program of the
//! host. A socket for datagrams could at any time. So that one stays with the process outside, which
//! carries what comes to it and what is answered ([`relay`]).
//!
//! What crosses the pipe is written lowest byte first. A request is the number of the address, whether
//! the guest has the port there alone, and the port in two bytes; the answer is the kernel's error
//! number in four. After a 0 the listener follows as Windows describes a socket for another process,
//! and one byte back says that it was opened. One connection is for one process. After a 0 for datagrams
//! the pipe carries those of that one socket, until either side closes it: whoever asks opens a pipe for
//! each.

use crate::beside::{self, Beside, Pipe, Whose};
use crate::contain::Container;
use crate::relay;
use crate::socket::HostSocket;
use dsx_kernel::localhost::{Opens, Way};
use dsx_syscall::channel::Socket as Kind;
use std::fs::File;
use std::io::{Error, Read, Result, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::windows::io::IntoRawHandle;
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
use windows_sys::Win32::Networking::WinSock::{
    bind, closesocket, listen, setsockopt, WSADuplicateSocketW, WSAGetLastError, WSASocketW,
    FROM_PROTOCOL_INFO, INVALID_SOCKET, IPPROTO_IPV6, IPV6_V6ONLY, SOCKET, SOL_SOCKET, SOMAXCONN,
    SO_EXCLUSIVEADDRUSE, SO_REUSEADDR, WSAEACCES, WSAEADDRINUSE, WSAEADDRNOTAVAIL,
    WSAPROTOCOL_INFOW, WSA_FLAG_OVERLAPPED,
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

/// Added to the number of the address in a request for datagrams.
const DATAGRAMS: u8 = 2;
/// Added to whether the guest has the port there alone when others of the guest's may have the same.
const SHARED: u8 = 2;

/// The kernel's error numbers: for an address another has (`EADDRINUSE`), for one the host has not
/// (`EADDRNOTAVAIL`), for a request that makes no sense (`EINVAL`), and for what the guest has no
/// word for (`EIO`).
const IN_USE: i32 = 98;
const NOT_HERE: i32 = 99;
const INVALID: i32 = 22;
const OTHER: i32 = 5;

/// How long the host's description of a socket for another process is.
const DESCRIBED: usize = size_of::<WSAPROTOCOL_INFOW>();

/// Makes listeners and sockets for datagrams for the kernel's process in a container, for as long as it
/// is kept. A socket goes with the pipe it is carried by, whichever side closes that.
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
        let ip = (place.checked_sub(DATAGRAMS)).and_then(|place| PLACES.get(usize::from(place)));
        if let Some(ip) = ip.filter(|_| port != 0) {
            let at = SocketAddr::new(*ip, port);
            match takes_datagrams(at, alone & 1 != 0, alone & SHARED != 0) {
                Ok(socket) => {
                    pipe.write_all(&0i32.to_le_bytes())?;
                    return relay::run(pipe, socket);
                }
                Err(error) => pipe.write_all(&error.to_le_bytes())?,
            }
            continue;
        }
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

/// A socket, for datagrams or for connections, that has the address `at`, and does not listen. With
/// `set` it has that option of the host's for who else may have the address.
fn at(at: SocketAddr, datagrams: bool, set: Option<i32>) -> std::result::Result<HostSocket, i32> {
    let socket = HostSocket::new(Kind {
        ipv6: at.is_ipv6(),
        datagrams,
        echoes: false,
    })
    .map_err(|_| OTHER)?;
    let alone = at.is_ipv6().then_some((IPPROTO_IPV6, IPV6_V6ONLY));
    let on = 1u32;
    for (level, which) in alone
        .into_iter()
        .chain(set.map(|which| (SOL_SOCKET, which)))
    {
        // SAFETY: an open socket, and a value as long as is said.
        if unsafe { setsockopt(socket.handle(), level, which, (&raw const on).cast(), 4) } != 0 {
            return Err(last_error());
        }
    }
    let (place, length) = relay::told(at);
    // SAFETY: an open socket, and an address as long as is said.
    match unsafe { bind(socket.handle(), (&raw const place).cast(), length) } {
        0 => Ok(socket),
        _ => Err(last_error()),
    }
}

/// Whether nobody else has every address of the port of `place`: this can have them for a moment then.
fn nobody_has_all(place: SocketAddr, datagrams: bool) -> std::result::Result<(), i32> {
    let every: IpAddr = match place.ip() {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    at(SocketAddr::new(every, place.port()), datagrams, None).map(drop)
}

/// A socket for datagrams at `place`, which nobody else gets unless it is `shared`. For `alone` see
/// [`listens`].
fn takes_datagrams(
    place: SocketAddr,
    alone: bool,
    shared: bool,
) -> std::result::Result<HostSocket, i32> {
    let which = match shared {
        true => SO_REUSEADDR,
        false => SO_EXCLUSIVEADDRUSE,
    };
    let socket = at(place, true, Some(which))?;
    if alone {
        nobody_has_all(place, true)?;
    }
    Ok(socket)
}

/// A socket that listens at `place`. Windows gives a program an address of a port that another
/// program of the same user has at every address, and who connects there reaches the new one. With
/// `alone` that is looked at: nobody else has every address of the port when this can have them for
/// a moment. It listens at none of them, so the host's firewall has nothing to ask the user.
fn listens(place: SocketAddr, alone: bool) -> std::result::Result<HostSocket, i32> {
    let socket = at(place, false, None)?;
    if alone {
        nobody_has_all(place, false)?;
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

    fn open_datagrams(
        &self,
        at: SocketAddr,
        alone: bool,
        shared: bool,
    ) -> std::result::Result<Way, i32> {
        let socket = std::mem::ManuallyDrop::new(takes_datagrams(at, alone, shared)?);
        Ok(Way::Socket(socket.handle()))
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

    fn open_datagrams(
        &self,
        at: SocketAddr,
        alone: bool,
        shared: bool,
    ) -> std::result::Result<Way, i32> {
        let place = (PLACES.iter().position(|ip| *ip == at.ip())).ok_or(NOT_HERE)?;
        let talk = || {
            let mut pipe = Pipe::open(SERVICE, &self.container)?;
            let [low, high] = at.port().to_le_bytes();
            let how = u8::from(alone) | if shared { SHARED } else { 0 };
            pipe.write_all(&[place as u8 + DATAGRAMS, how, low, high])?;
            let mut error = [0; 4];
            pipe.read_exact(&mut error)?;
            Ok(match i32::from_le_bytes(error) {
                0 => Ok(Way::Relay(pipe.into_handle().into_raw_handle() as usize)),
                error => Err(error),
            })
        };
        talk().unwrap_or_else(|why: Error| {
            eprintln!("no socket for datagrams at localhost could be asked for: {why}");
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
