//! The host's proxy, for the programs of the guest.
//!
//! A host says for each destination whether a connection goes through a proxy and through which
//! (a setting, or a script its administrator gives it), and its own programs ask it each time.
//! The guest's programs know of one proxy for everything. So they are told of one in the guest,
//! which is this: it hears where a program wants to go, as any HTTP proxy does, has the host say
//! what is on the way there ([`host::ways`]), and goes that way.
//!
//! One connection of the program's is one connection of the host's, to the proxy or to the
//! destination itself. This makes it and says the first word ([`reach`]), and what is made then
//! carries the rest by itself: nothing here copies what goes over it.

#[cfg_attr(windows, path = "host.mingw.rs")]
#[cfg_attr(not(windows), path = "host.rs")]
pub mod host;
mod request;

use request::Request;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// What is on the way to a destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// Nothing.
    Direct,
    /// A proxy that speaks HTTP, at a name or an address, and a port.
    Http(String, u16),
    /// A proxy that speaks SOCKS 5.
    Socks(String, u16),
}

/// The longest beginning of a request or an answer that this reads.
pub const LONGEST: usize = 32 * 1024;

/// How long a proxy may take for each word of the first exchange. It connects to the destination
/// meanwhile, for which a host gives up after about 20 seconds.
const PATIENCE: Duration = Duration::from_secs(60);

/// What became of a request.
pub struct Reached {
    /// The connection that the program's is one with from here on. Without one, the program's
    /// ends after what it is told.
    pub stream: Option<TcpStream>,
    /// What the program is told first.
    pub told: Vec<u8>,
}

impl Reached {
    fn refused(status: &str) -> Self {
        Self {
            stream: None,
            told: format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                .into_bytes(),
        }
    }
}

/// Where the beginning of a request or an answer ends in `bytes`, after its empty line.
pub fn end_of_head(bytes: &[u8]) -> Option<usize> {
    (bytes.windows(4).position(|four| four == b"\r\n\r\n")).map(|at| at + 4)
}

/// Goes where the request that begins with `head` wants to, the way that `ways` says for its
/// address. What the program sends after the head is not for this: it goes over what is made.
pub fn reach(head: &[u8], ways: impl FnOnce(&str) -> Vec<Way>) -> Reached {
    let Some(request) = Request::read(head) else {
        return Reached::refused("400 Bad Request");
    };
    let mut status = "502 Bad Gateway";
    for way in ways(&request.url) {
        match go(&request, &way) {
            Ok((stream, told)) => {
                return Reached {
                    stream: Some(stream),
                    told,
                }
            }
            Err(error) if error.kind() == ErrorKind::PermissionDenied => status = "403 Forbidden",
            Err(error) if error.kind() == ErrorKind::TimedOut => status = "504 Gateway Timeout",
            Err(_) => {}
        }
    }
    Reached::refused(status)
}

fn go(request: &Request, way: &Way) -> io::Result<(TcpStream, Vec<u8>)> {
    const MADE: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";
    let (mut stream, told) = match way {
        Way::Direct => (
            connect((request.host.as_str(), request.port), true)?,
            MADE.to_vec(),
        ),
        Way::Socks(host, port) => {
            let mut stream = connect((host.as_str(), *port), false)?;
            socks(&mut stream, &request.host, request.port)?;
            (stream, MADE.to_vec())
        }
        Way::Http(host, port) => {
            let mut stream = connect((host.as_str(), *port), false)?;
            stream.write_all(&request.for_proxy())?;
            if !request.tunnel {
                stream.set_read_timeout(None)?;
                return Ok((stream, Vec::new()));
            }
            // Also when it says no: why is for the program to read.
            let told = answer(&mut stream)?;
            (stream, told)
        }
    };
    stream.set_read_timeout(None)?;
    if request.tunnel {
        return Ok((stream, told));
    }
    stream.write_all(&request.for_origin())?;
    Ok((stream, Vec::new()))
}

/// Connects to the first of the addresses that answers. One that is `theirs` is the program's
/// choice, and not this computer itself: that is the guest to the program, and not the host.
fn connect(to: impl ToSocketAddrs, theirs: bool) -> io::Result<TcpStream> {
    let mut last = ErrorKind::NotFound.into();
    for address in to.to_socket_addrs()? {
        if theirs && is_here(address) {
            last = ErrorKind::PermissionDenied.into();
            continue;
        }
        match TcpStream::connect(address) {
            Ok(stream) => {
                stream.set_read_timeout(Some(PATIENCE))?;
                // The first words are waited for, each way.
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn is_here(address: SocketAddr) -> bool {
    let address = match address.ip() {
        IpAddr::V6(it) => it.to_ipv4_mapped().map_or(IpAddr::V6(it), IpAddr::V4),
        it => it,
    };
    address.is_loopback() || address.is_unspecified()
}

/// Reads the beginning of an answer, and nothing after it.
fn answer(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    let mut seen = [0; 4096];
    loop {
        let count = stream.peek(&mut seen)?;
        if count == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let before = head.len();
        head.extend_from_slice(&seen[..count]);
        let end = end_of_head(&head);
        head.truncate(end.unwrap_or(head.len()));
        // It is there, as it was just seen.
        stream.read_exact(&mut seen[..head.len() - before])?;
        if end.is_some() {
            return Ok(head);
        }
        if head.len() > LONGEST {
            return Err(ErrorKind::InvalidData.into());
        }
    }
}

/// Has a SOCKS 5 proxy connect to the destination, by its name when it has one.
fn socks(stream: &mut TcpStream, host: &str, port: u16) -> io::Result<()> {
    const VERSION: u8 = 5;
    // One way to say who asks: not at all.
    stream.write_all(&[VERSION, 1, 0])?;
    let mut chosen = [0; 2];
    stream.read_exact(&mut chosen)?;
    if chosen != [VERSION, 0] {
        return Err(ErrorKind::Unsupported.into());
    }
    let mut asked = vec![VERSION, 1, 0];
    match host.parse() {
        Ok(IpAddr::V4(it)) => {
            asked.push(1);
            asked.extend(it.octets());
        }
        Ok(IpAddr::V6(it)) => {
            asked.push(4);
            asked.extend(it.octets());
        }
        Err(_) => {
            let length = u8::try_from(host.len()).map_err(|_| ErrorKind::InvalidInput)?;
            asked.extend([3, length]);
            asked.extend(host.as_bytes());
        }
    }
    asked.extend(port.to_be_bytes());
    stream.write_all(&asked)?;
    let mut told = [0; 4];
    stream.read_exact(&mut told)?;
    if told[1] != 0 {
        return Err(ErrorKind::ConnectionRefused.into());
    }
    // The address it has there, which nobody asks for, and its port.
    let rest = match told[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut length = [0];
            stream.read_exact(&mut length)?;
            length[0].into()
        }
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    stream.read_exact(&mut vec![0; rest + 2])
}
