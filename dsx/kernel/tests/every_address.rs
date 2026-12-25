//! A port of the guest's at every address, beside a program of the host that has it at every address:
//! of IPv4, of IPv6, or of both with one socket for IPv6. The guest gets what Linux gives a program
//! beside another there. Only one for IPv4 and one for IPv6 alone have nothing in common, so those two
//! may have one port, and each other pair may not.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_kernel::apart::{Done, Make};
use dsx_kernel::datagrams::Wanted;
use dsx_kernel::links::Links;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The kernel's error number for a port that another has (`EADDRINUSE`).
const IN_USE: i32 = 98;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Ipv4,
    Ipv6Alone,
    Both,
}

const KINDS: [Kind; 3] = [Kind::Ipv4, Kind::Ipv6Alone, Kind::Both];

impl Kind {
    fn at(self, port: u16) -> SocketAddr {
        match self {
            Self::Ipv4 => (Ipv4Addr::UNSPECIFIED, port).into(),
            _ => (Ipv6Addr::UNSPECIFIED, port).into(),
        }
    }

    /// Whether Linux gives a program this one while another has `other`.
    fn beside(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Ipv4, Self::Ipv6Alone) | (Self::Ipv6Alone, Self::Ipv4)
        )
    }
}

#[cfg(windows)]
mod host {
    use super::Kind;
    use std::net::UdpSocket;
    use std::os::windows::io::FromRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        bind, setsockopt, WSASocketW, AF_INET, AF_INET6, INVALID_SOCKET, IPPROTO_IPV6, IPV6_V6ONLY,
        SOCKADDR_IN, SOCKADDR_IN6, SOCK_DGRAM, SOCK_STREAM, SOL_SOCKET, SO_REUSEADDR,
        WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
    };

    pub fn socket(ipv6: bool, datagrams: bool) -> usize {
        // The host's sockets have to be begun with, which the standard library does for its own.
        drop(UdpSocket::bind("127.0.0.1:0").unwrap());
        let family = if ipv6 { AF_INET6 } else { AF_INET };
        let kind = if datagrams { SOCK_DGRAM } else { SOCK_STREAM };
        let how = WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT;
        // SAFETY: the call takes values only.
        let socket = unsafe { WSASocketW(family.into(), kind, 0, std::ptr::null(), 0, how) };
        assert_ne!(socket, INVALID_SOCKET);
        socket
    }

    pub fn program(kind: Kind, datagrams: bool, shared: bool) -> UdpSocket {
        let socket = socket(kind != Kind::Ipv4, datagrams);
        let set = |level: i32, which: i32, value: u32| {
            // SAFETY: a word of this function's.
            let set = unsafe { setsockopt(socket, level, which, (&raw const value).cast(), 4) };
            assert_eq!(set, 0);
        };
        if kind != Kind::Ipv4 {
            set(IPPROTO_IPV6, IPV6_V6ONLY, (kind == Kind::Ipv6Alone).into());
        }
        if shared {
            set(SOL_SOCKET, SO_REUSEADDR, 1);
        }
        // SAFETY: zeros are every address and any port, once the family is said, and each address is
        // as long as is said.
        let bound = unsafe {
            if kind == Kind::Ipv4 {
                let mut at: SOCKADDR_IN = std::mem::zeroed();
                at.sin_family = AF_INET;
                bind(socket, (&raw const at).cast(), size_of_val(&at) as i32)
            } else {
                let mut at: SOCKADDR_IN6 = std::mem::zeroed();
                at.sin6_family = AF_INET6;
                bind(socket, (&raw const at).cast(), size_of_val(&at) as i32)
            }
        };
        assert_eq!(bound, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: made above, and nobody else's. One for connections says where it is as well.
        unsafe { UdpSocket::from_raw_socket(socket as _) }
    }
}

#[cfg(unix)]
mod host {
    use super::Kind;
    use std::net::UdpSocket;
    use std::os::fd::FromRawFd;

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

    pub fn program(kind: Kind, datagrams: bool, shared: bool) -> UdpSocket {
        let socket = socket(kind != Kind::Ipv4, datagrams) as i32;
        let set = |level: i32, which: i32, value: bool| {
            let value = libc::c_int::from(value);
            // SAFETY: a word of this function's.
            let set =
                unsafe { libc::setsockopt(socket, level, which, (&raw const value).cast(), 4) };
            assert_eq!(set, 0);
        };
        if kind != Kind::Ipv4 {
            let alone = kind == Kind::Ipv6Alone;
            set(libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, alone);
        }
        if shared {
            set(libc::SOL_SOCKET, libc::SO_REUSEADDR, true);
        }
        // SAFETY: zeros are every address and any port, once the family is said, and each address is
        // as long as is said.
        let bound = unsafe {
            if kind == Kind::Ipv4 {
                let mut at: libc::sockaddr_in = std::mem::zeroed();
                at.sin_family = libc::AF_INET as libc::sa_family_t;
                #[cfg(target_os = "macos")]
                {
                    at.sin_len = size_of_val(&at) as u8;
                }
                let length = size_of_val(&at) as libc::socklen_t;
                libc::bind(socket, (&raw const at).cast(), length)
            } else {
                let mut at: libc::sockaddr_in6 = std::mem::zeroed();
                at.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                #[cfg(target_os = "macos")]
                {
                    at.sin6_len = size_of_val(&at) as u8;
                }
                let length = size_of_val(&at) as libc::socklen_t;
                libc::bind(socket, (&raw const at).cast(), length)
            }
        };
        assert_eq!(bound, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: made above, and nobody else's. One for connections says where it is as well.
        unsafe { UdpSocket::from_raw_fd(socket) }
    }
}

fn make(datagrams: bool) -> Option<Make<'static>> {
    let made = move |ipv6| Ok(host::socket(ipv6, datagrams));
    Some(Make {
        now: Box::new(made),
        later: Arc::new(move |ipv6, done: Done| done(made(ipv6))),
    })
}

fn binds(links: &Links, kind: Kind, port: u16) -> Result<u64, i32> {
    let first = host::socket(kind != Kind::Ipv4, false);
    let alone = kind == Kind::Ipv6Alone;
    links.bind_with(first, kind.at(port), alone, || make(false))
}

fn opens(links: &Links, kind: Kind, port: u16, exact: bool, shared: bool) -> Result<u64, i32> {
    let wanted = Wanted {
        exact,
        shared,
        ipv6_alone: kind == Kind::Ipv6Alone,
        ..Wanted::default()
    };
    let first = host::socket(kind != Kind::Ipv4, true);
    links.datagrams_with(first, kind.at(port), wanted, || make(true))
}

/// One test at a time: each lets go of a port and asks for it again, and another that has the host
/// choose ports could be given that one in between.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn port_of(program: &UdpSocket) -> u16 {
    program.local_addr().unwrap().port()
}

/// Has the guest ask for each kind beside each, and says of all that are not as on Linux.
fn as_on_linux(
    datagrams: bool,
    shared: bool,
    asks: impl Fn(&Links, Kind, u16) -> Result<u64, i32>,
) {
    let _alone = alone();
    let links = Links::new(&[], || {});
    let mut wrong = Vec::new();
    for other in KINDS {
        for kind in KINDS {
            let program = host::program(other, datagrams, false);
            let port = port_of(&program);
            let had = asks(&links, kind, port);
            let well = match kind.beside(other) {
                true => had.is_ok(),
                false => had == Err(IN_USE),
            };
            if !well {
                wrong.push(format!("{kind:?} beside a program with {other:?}: {had:?}"));
            }
            if let Ok(number) = had {
                links.close(number);
            }
            // Nothing of the guest's is left where it was refused, and it has the port after that.
            drop(program);
            match asks(&links, kind, port) {
                Ok(number) => links.close(number),
                Err(error) => wrong.push(format!("{kind:?} once {other:?} is gone: {error}")),
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "datagrams: {datagrams}, shared: {shared}: {wrong:#?}"
    );
}

#[test]
fn fr28_connections_to_a_port_another_has_at_every_address_are_not_the_guests() {
    as_on_linux(false, false, binds);
}

#[test]
fn fr28_datagrams_to_a_port_another_has_at_every_address_are_not_the_guests() {
    as_on_linux(true, false, |links, kind, port| {
        opens(links, kind, port, true, false)
    });
}

/// A server often has one socket for IPv4 and one for IPv6 alone at the same port. What the guest has
/// itself is no other program's, and it gets the second. Each other pair is refused as on Linux,
/// where the first of two for connections has to listen for that.
#[test]
fn fr28_the_guest_has_a_port_for_ipv4_and_for_ipv6_alone() {
    let _alone = alone();
    let links = Links::new(&[], || {});
    let mut wrong = Vec::new();
    for datagrams in [false, true] {
        let asks = |kind, port| match datagrams {
            true => opens(&links, kind, port, true, false),
            false => binds(&links, kind, port),
        };
        for first in KINDS {
            for second in KINDS {
                // One that nobody has for either kind.
                let port = port_of(&host::program(Kind::Both, datagrams, false));
                let own = asks(first, port).unwrap();
                if !datagrams {
                    let given = links.takes_sockets_for_listens() && !links.is_apart(own, || None);
                    let next = given.then(|| host::socket(first != Kind::Ipv4, false));
                    links.listen(own, next, 8).unwrap();
                }
                let had = asks(second, port);
                let well = match second.beside(first) {
                    true => had.is_ok(),
                    false => had == Err(IN_USE),
                };
                if !well {
                    wrong.push(format!(
                        "{second:?} beside the guest's own {first:?}, datagrams: {datagrams}: {had:?}"
                    ));
                }
                had.into_iter().for_each(|number| links.close(number));
                links.close(own);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Both have to say so for a port to be shared, and the program of the host does not.
#[test]
fn fr28_a_port_another_keeps_for_itself_is_not_shared_with_the_guest() {
    as_on_linux(true, true, |links, kind, port| {
        opens(links, kind, port, true, true)
    });
}

/// macOS shares one with a program that says so in another way.
#[cfg(not(target_os = "macos"))]
#[test]
fn fr28_a_port_that_both_share_is_the_guests_whatever_kind_the_other_has() {
    let _alone = alone();
    let links = Links::new(&[], || {});
    for other in KINDS {
        for kind in KINDS {
            let program = host::program(other, true, true);
            let had = opens(&links, kind, port_of(&program), true, true);
            let number = had.unwrap_or_else(|error| panic!("{kind:?} beside {other:?}: {error}"));
            links.close(number);
        }
    }
}

/// As the first datagram of a program that asked for no port: it has another one.
#[test]
fn fr28_who_only_sends_has_a_port_that_nobody_has() {
    let _alone = alone();
    let links = Links::new(&[], || {});
    let mut wrong = Vec::new();
    for other in KINDS {
        for kind in KINDS {
            let program = host::program(other, true, false);
            let port = port_of(&program);
            let link = opens(&links, kind, port, false, false).unwrap();
            let has = links.here(link).unwrap().port();
            if has == 0 || (has == port) != kind.beside(other) {
                wrong.push(format!("{kind:?} beside {other:?} at {port}: {has}"));
            }
            links.close(link);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Nobody is asked who has a port that Windows chose, so it has to be one that no program has for
/// another kind.
#[cfg(windows)]
#[test]
fn fr28_windows_chooses_no_port_that_another_kind_has() {
    let _alone = alone();
    let links = Links::new(&[], || {});
    for datagrams in [false, true] {
        for (other, kinds) in [
            (Kind::Both, [Kind::Ipv4, Kind::Ipv6Alone]),
            (Kind::Ipv4, [Kind::Both, Kind::Both]),
            (Kind::Ipv6Alone, [Kind::Both, Kind::Both]),
        ] {
            let programs: Vec<_> = (0..1000)
                .map(|_| host::program(other, datagrams, false))
                .collect();
            let had: std::collections::BTreeSet<u16> = programs.iter().map(port_of).collect();
            let mut numbers = Vec::new();
            for kind in kinds {
                for _ in 0..500 {
                    let first = host::socket(kind != Kind::Ipv4, datagrams);
                    let alone = kind == Kind::Ipv6Alone;
                    let none = || panic!("it asks for a socket more");
                    let number = if datagrams {
                        let wanted = Wanted {
                            exact: true,
                            ipv6_alone: alone,
                            ..Wanted::default()
                        };
                        links.datagrams_with(first, kind.at(0), wanted, none)
                    } else {
                        links.bind_with(first, kind.at(0), alone, none)
                    };
                    let number = number.unwrap();
                    let port = links.here(number).unwrap().port();
                    assert!(!had.contains(&port), "{kind:?} at {port} beside {other:?}");
                    numbers.push(number);
                }
            }
            numbers.into_iter().for_each(|number| links.close(number));
        }
    }
}
