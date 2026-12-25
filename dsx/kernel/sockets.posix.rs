//! A connection over a socket of a host with POSIX calls (Linux, macOS), which a guest process
//! made.
//!
//! What the host says goes to the guest as the guest kernel numbers it (`poll::guest`): Linux
//! numbers its errors as the guest's kernel does, and macOS's are told as Linux numbers them.

use super::host::{checked, waits_in_no_call, Busy, Watch, ABORTED};
use super::{Carrier, Link, Setting};
use crate::apart::{Every, How, IN_USE};
use crate::poll::{self, errno};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;

/// How long a connection is quiet before the host asks whether the other side is there.
#[cfg(target_os = "linux")]
const KEEP_QUIET: libc::c_int = libc::TCP_KEEPIDLE;
#[cfg(target_os = "macos")]
const KEEP_QUIET: libc::c_int = libc::TCP_KEEPALIVE;

/// The kernel's error number for what the host has no word for (`EIO`).
const NO_WORD: i32 = 5;

pub(crate) fn number_of(error: io::Error) -> i32 {
    error.raw_os_error().map_or(NO_WORD, poll::guest)
}

pub(crate) fn last() -> i32 {
    number_of(io::Error::last_os_error())
}

/// An address as Linux's calls take it.
pub(crate) struct Address {
    place: libc::sockaddr_storage,
    length: libc::socklen_t,
}

impl Address {
    pub(crate) fn of(address: SocketAddr) -> Self {
        // SAFETY: zeros are no address, which this fills.
        let mut place: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let length = match address {
            SocketAddr::V4(it) => {
                // SAFETY: zeros are no address, which this fills; a host whose addresses say their
                // own length (macOS) is told it.
                let mut v4: libc::sockaddr_in = unsafe { std::mem::zeroed() };
                #[cfg(target_os = "macos")]
                {
                    v4.sin_len = size_of::<libc::sockaddr_in>() as u8;
                }
                v4.sin_family = libc::AF_INET as libc::sa_family_t;
                v4.sin_port = it.port().to_be();
                v4.sin_addr = libc::in_addr {
                    s_addr: u32::from_ne_bytes(it.ip().octets()),
                };
                // SAFETY: the room holds any address.
                unsafe {
                    std::ptr::from_mut(&mut place)
                        .cast::<libc::sockaddr_in>()
                        .write(v4)
                };
                size_of::<libc::sockaddr_in>()
            }
            SocketAddr::V6(it) => {
                // SAFETY: as above.
                let mut v6: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
                #[cfg(target_os = "macos")]
                {
                    v6.sin6_len = size_of::<libc::sockaddr_in6>() as u8;
                }
                v6.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                v6.sin6_port = it.port().to_be();
                v6.sin6_addr = libc::in6_addr {
                    s6_addr: it.ip().octets(),
                };
                v6.sin6_scope_id = it.scope_id();
                // SAFETY: as above.
                unsafe {
                    std::ptr::from_mut(&mut place)
                        .cast::<libc::sockaddr_in6>()
                        .write(v6)
                };
                size_of::<libc::sockaddr_in6>()
            }
        };
        Self {
            place,
            length: length as libc::socklen_t,
        }
    }

    pub(crate) fn at(&self) -> (*const libc::sockaddr, libc::socklen_t) {
        (std::ptr::from_ref(&self.place).cast(), self.length)
    }
}

/// The address Linux wrote to `place`.
pub(crate) fn address(place: &libc::sockaddr_storage) -> Option<SocketAddr> {
    // SAFETY: Linux wrote an address of the family it says, and the room holds either.
    unsafe {
        match i32::from(place.ss_family) {
            libc::AF_INET => {
                let it = &*std::ptr::from_ref(place).cast::<libc::sockaddr_in>();
                let ip = Ipv4Addr::from(it.sin_addr.s_addr.to_ne_bytes());
                Some(SocketAddrV4::new(ip, u16::from_be(it.sin_port)).into())
            }
            libc::AF_INET6 => {
                let it = &*std::ptr::from_ref(place).cast::<libc::sockaddr_in6>();
                let ip = Ipv6Addr::from(it.sin6_addr.s6_addr);
                let port = u16::from_be(it.sin6_port);
                Some(SocketAddrV6::new(ip, port, 0, it.sin6_scope_id).into())
            }
            _ => None,
        }
    }
}

/// The address `ask` writes of `socket`.
fn asked(
    socket: RawFd,
    ask: unsafe extern "C" fn(
        libc::c_int,
        *mut libc::sockaddr,
        *mut libc::socklen_t,
    ) -> libc::c_int,
) -> Option<SocketAddr> {
    // SAFETY: zeros are no address.
    let mut place: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut length = size_of_val(&place) as libc::socklen_t;
    // SAFETY: room of the size given.
    if unsafe { ask(socket, std::ptr::from_mut(&mut place).cast(), &mut length) } != 0 {
        return None;
    }
    address(&place)
}

/// The socket's own address.
pub(crate) fn here(socket: RawFd) -> Option<SocketAddr> {
    asked(socket, libc::getsockname)
}

/// The address of the socket's other side.
fn peer(socket: RawFd) -> Option<SocketAddr> {
    asked(socket, libc::getpeername)
}

pub(crate) fn set<T>(socket: RawFd, level: i32, which: i32, value: &T) -> bool {
    // SAFETY: the value is as long as is said.
    unsafe {
        libc::setsockopt(
            socket,
            level,
            which,
            std::ptr::from_ref(value).cast(),
            size_of::<T>() as libc::socklen_t,
        ) == 0
    }
}

/// Has `socket` have the address `at`.
fn have(socket: RawFd, at: SocketAddr) -> Result<(), i32> {
    let address = Address::of(at);
    let (at, length) = address.at();
    // SAFETY: an address as long as is said.
    match unsafe { libc::bind(socket, at, length) } {
        0 => Ok(()),
        _ => Err(last()),
    }
}

/// Has `socket` take an address that others have too when they want it so, or that connections of
/// who had it before still have.
fn beside(socket: RawFd) {
    let on: libc::c_int = 1;
    set(socket, libc::SOL_SOCKET, libc::SO_REUSEADDR, &on);
}

/// Has `socket`, one for IPv6 alone or for both kinds as it was told, have the address `at` with no
/// other program there, unless it is one to share. Whether that shows that no other program has
/// every address.
///
/// A port for connections is had again while connections of who had it before still end. Linux still
/// refuses it when somebody else has it.
#[cfg(target_os = "linux")]
pub(crate) fn own(socket: RawFd, at: SocketAddr, how: How) -> Result<bool, i32> {
    if how.shared || !how.datagrams {
        beside(socket);
    }
    have(socket, at).map(|()| false)
}

/// Has `socket`, one for IPv6 alone or for both kinds as it was told, have the address `at` with no
/// other program there, unless it is one to share. Whether that shows that no other program has
/// every address.
///
/// macOS refuses a port also for connections of who had it before that still end, unless the socket
/// takes it beside others. One for every address is then given it beside a program that has it at
/// one, and who comes there reaches that program: so that is never asked for so. One for a single
/// address is still refused where another waits at that very address, but not beside one that has
/// every address, which [`nobody_has_all`] says.
#[cfg(target_os = "macos")]
pub(crate) fn own(socket: RawFd, at: SocketAddr, how: How) -> Result<bool, i32> {
    if how.shared {
        beside(socket);
    }
    if at.is_ipv6() && at.ip().is_unspecified() && !is_for_ipv6_alone(socket) {
        return own_of_both(socket, at.port(), how).map(|()| true);
    }
    if how.shared {
        // Nothing but another for every address refuses that one.
        return have(socket, at).map(|()| at.ip().is_unspecified());
    }
    match have(socket, at) {
        Err(IN_USE) if !how.datagrams && how.one_of_all => {
            beside(socket);
            have(socket, at).map(|()| false)
        }
        had => had.map(|()| true),
    }
}

/// Has `socket`, one for both kinds, have `port` at every address with no other program there.
///
/// macOS gives it one that another program has at every address of IPv4, and who comes over IPv4
/// then reaches that program. A socket for IPv4 is refused there, so one has the port first. The
/// other is given it beside that one by the same rule, so nobody comes between the two.
#[cfg(target_os = "macos")]
fn own_of_both(socket: RawFd, port: u16, how: How) -> Result<(), i32> {
    // Each of these is another port while the ones before are held.
    let mut passed = Vec::new();
    loop {
        let ipv4 = question(false, how).map_err(number_of)?;
        if how.shared {
            beside(ipv4.as_raw_fd());
        }
        have(ipv4.as_raw_fd(), (Ipv4Addr::UNSPECIFIED, port).into())?;
        let chosen = here(ipv4.as_raw_fd()).ok_or_else(last)?.port();
        match have(socket, (Ipv6Addr::UNSPECIFIED, chosen).into()) {
            // Any port will do, and this one is another's for IPv6.
            Err(IN_USE) if port == 0 => passed.push(ipv4),
            had => return had,
        }
    }
}

#[cfg(target_os = "macos")]
fn is_for_ipv6_alone(socket: RawFd) -> bool {
    let mut alone: libc::c_int = 0;
    let mut length = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: room of the size given.
    let asked = unsafe {
        libc::getsockopt(
            socket,
            libc::IPPROTO_IPV6,
            libc::IPV6_V6ONLY,
            std::ptr::from_mut(&mut alone).cast(),
            &mut length,
        )
    };
    asked == 0 && alone != 0
}

/// A socket of this process's own to ask the host with. No program this process starts gets it,
/// which would keep the address.
pub(crate) fn question(ipv6: bool, how: How) -> io::Result<OwnedFd> {
    let family = if ipv6 { libc::AF_INET6 } else { libc::AF_INET };
    let kind = match how.datagrams {
        true => libc::SOCK_DGRAM,
        false => libc::SOCK_STREAM,
    };
    #[cfg(target_os = "linux")]
    let kind = kind | libc::SOCK_CLOEXEC;
    // SAFETY: plain values.
    let socket = unsafe { libc::socket(family, kind, 0) };
    if socket < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: made just now, and the caller's to close.
    let socket = unsafe { OwnedFd::from_raw_fd(socket) };
    #[cfg(target_os = "macos")]
    // SAFETY: plain values; the socket is open.
    unsafe {
        libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC)
    };
    Ok(socket)
}

/// Whether another program has `at`, asked for with a socket of this process's own, which is let go
/// of at once. A host that gives none has no answer.
pub(crate) fn is_taken(at: SocketAddr, how: How) -> bool {
    let Ok(socket) = question(at.is_ipv6(), how) else {
        return false;
    };
    let socket = socket.as_raw_fd();
    if at.is_ipv6() {
        let alone: libc::c_int = 1;
        set(socket, libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, &alone);
    }
    refused_there(socket, at, how) == Err(IN_USE)
}

#[cfg(target_os = "linux")]
fn refused_there(socket: RawFd, at: SocketAddr, how: How) -> Result<(), i32> {
    own(socket, at, how).map(drop)
}

/// Beside others only one that has just that address refuses it: not a socket of the guest's own
/// that has every address to hear what is sent to many, and is let go of first when one is had there.
#[cfg(target_os = "macos")]
fn refused_there(socket: RawFd, at: SocketAddr, _: How) -> Result<(), i32> {
    beside(socket);
    have(socket, at)
}

/// Whether connections of who had a port before keep others from it while they end, unless whoever
/// asks looks for others itself.
pub(crate) const ENDING_KEEPS: bool = cfg!(target_os = "macos");

/// Whether every address of both kinds is one more thing to have, beside every address of IPv4 and
/// every one of IPv6. Here a program that has both has each, and who asks for one of them is told.
pub(crate) const BOTH_APART: bool = false;

/// Whether no other program has `port` at `every` address of that kind, with `socket`, which was made
/// for the question.
pub(crate) fn nobody_has(socket: usize, port: u16, every: Every, how: How) -> Result<(), i32> {
    // SAFETY: the caller gives the socket away.
    let socket = unsafe { OwnedFd::from_raw_fd(socket as RawFd) };
    let socket = socket.as_raw_fd();
    let ipv6 = every.ipv6();
    if ipv6 {
        let alone: libc::c_int = 1;
        set(socket, libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, &alone);
    }
    ask_for_all(socket, port, ipv6, how)
}

/// Linux says so at any address that nobody has by itself, such as one of those that are kept for
/// examples. It has to be asked for as one that the computer does not have.
#[cfg(target_os = "linux")]
fn ask_for_all(socket: RawFd, port: u16, ipv6: bool, how: How) -> Result<(), i32> {
    let away: libc::c_int = 1;
    set(socket, libc::IPPROTO_IP, libc::IP_FREEBIND, &away);
    let example: IpAddr = match ipv6 {
        true => Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into(),
        false => Ipv4Addr::new(192, 0, 2, 1).into(),
    };
    own(socket, SocketAddr::new(example, port), how).map(drop)
}

/// macOS says so when every address is asked for beside others, which it refuses only where another
/// has just that. It refuses it as well where another user's program has the port at one address,
/// which looks the same: the guest is then refused a port that connections of who had it before
/// still have.
#[cfg(target_os = "macos")]
fn ask_for_all(socket: RawFd, port: u16, ipv6: bool, _: How) -> Result<(), i32> {
    beside(socket);
    let every: IpAddr = match ipv6 {
        true => Ipv6Addr::UNSPECIFIED.into(),
        false => Ipv4Addr::UNSPECIFIED.into(),
    };
    have(socket, SocketAddr::new(every, port))
}

/// Linux's number for an error a socket has, and clears it.
fn pending_error(socket: RawFd) -> i32 {
    let mut error: libc::c_int = 0;
    let mut length = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: room of the size given.
    let asked = unsafe {
        libc::getsockopt(
            socket,
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            std::ptr::from_mut(&mut error).cast(),
            &mut length,
        )
    };
    if asked == 0 {
        poll::guest(error)
    } else {
        last()
    }
}

struct Stream(Busy);

/// Has `link` hear when something came, which Linux keeps until it is taken.
fn stir_when(watch: &Arc<Watch>, link: Arc<Link>) -> io::Result<()> {
    watch.when(
        false,
        Box::new(move |ready| match ready {
            true => link.stirred(),
            false => link.failed(true, ABORTED),
        }),
    )
}

fn write_when(watch: &Arc<Watch>, link: Arc<Link>, from: usize, length: usize) -> io::Result<()> {
    let again = watch.clone();
    watch.when(
        true,
        Box::new(move |ready| {
            let put = ready
                .then(|| again.with(|fd| super::host::put(fd, from as *const u8, length)))
                .flatten();
            match put {
                Some(Ok(count)) => link.went(count),
                Some(Err(errno::EAGAIN | errno::EINTR)) => {
                    if let Err(error) = write_when(&again, link.clone(), from, length) {
                        link.failed(false, number_of(error));
                    }
                }
                Some(Err(error)) => link.failed(false, error),
                None => link.failed(false, ABORTED),
            }
        }),
    )
}

impl Carrier for Stream {
    /// Linux keeps what comes until it is asked for, and this is told of it without a place for
    /// it.
    fn read(&self, link: &Arc<Link>, _: *mut u8, _: usize) -> Result<(), i32> {
        stir_when(&self.0.watch(), link.clone()).map_err(number_of)
    }

    fn watches(&self) -> bool {
        true
    }

    fn take(&self, to: *mut u8, room: usize) -> Result<Option<usize>, i32> {
        let taken = self.0.with(|socket| {
            // SAFETY: the memory is the link's, as large as is said.
            checked(unsafe { libc::recv(socket, to.cast(), room, libc::MSG_DONTWAIT) })
        });
        match taken.ok_or(0)? {
            Ok(count) => Ok(Some(count)),
            Err(errno::EAGAIN | errno::EINTR) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn write(&self, link: &Arc<Link>, from: *const u8, length: usize) -> Result<(), i32> {
        write_when(&self.0.watch(), link.clone(), from as usize, length).map_err(number_of)
    }

    fn cancel(&self) {
        self.0.cancel();
    }

    fn one_way(&self) -> bool {
        true
    }

    fn finish(&self) {
        self.0.with(|socket| {
            // SAFETY: the socket is open.
            unsafe { libc::shutdown(socket, libc::SHUT_WR) }
        });
    }

    fn set(&self, setting: Setting) {
        self.0.with(|socket| {
            let int = |on: bool| libc::c_int::from(on);
            match setting {
                Setting::NoDelay(on) => {
                    set(socket, libc::IPPROTO_TCP, libc::TCP_NODELAY, &int(on));
                }
                Setting::Reset => {
                    let at_once = libc::linger {
                        l_onoff: 1,
                        l_linger: 0,
                    };
                    set(socket, libc::SOL_SOCKET, libc::SO_LINGER, &at_once);
                }
                Setting::Whole(_) | Setting::Broadcast(_) | Setting::Group(_) => {}
                Setting::KeepAlive(asks) => {
                    if let Some(asks) = asks {
                        let tcp = libc::IPPROTO_TCP;
                        set(socket, tcp, KEEP_QUIET, &(asks.quiet as libc::c_int));
                        set(
                            socket,
                            tcp,
                            libc::TCP_KEEPINTVL,
                            &(asks.again as libc::c_int),
                        );
                        set(
                            socket,
                            tcp,
                            libc::TCP_KEEPCNT,
                            &(asks.questions as libc::c_int),
                        );
                    }
                    let on = int(asks.is_some());
                    set(socket, libc::SOL_SOCKET, libc::SO_KEEPALIVE, &on);
                }
            }
        });
    }

    fn close(&self) {
        self.0.close();
    }
}

/// Has `link` be the connection that `socket` is already, and returns whose it is.
pub(super) fn accepted(link: &Arc<Link>, socket: usize) -> Result<SocketAddr, i32> {
    // SAFETY: the caller gives the socket away.
    let busy = unsafe { Busy::of(socket) }.map_err(number_of)?;
    let (whose, mine) = busy
        .with(|socket| (peer(socket), here(socket)))
        .ok_or(NO_WORD)?;
    let whose = whose.ok_or_else(last)?;
    let _ = link.carrier.set(Box::new(Stream(busy)));
    link.reached(mine);
    Ok(whose)
}

/// The other side answered, or did not.
fn reached_when(watch: &Arc<Watch>, link: Arc<Link>) -> io::Result<()> {
    let again = watch.clone();
    watch.when(
        true,
        Box::new(move |ready| {
            let answered = ready
                .then(|| again.with(|socket| (pending_error(socket), here(socket))))
                .flatten();
            match answered {
                Some((0, here)) => link.reached(here),
                Some((error, _)) => link.unreached(error),
                None => link.unreached(ABORTED),
            }
        }),
    )
}

/// Closes `socket`, which the caller gives away and nothing is done with.
pub(crate) fn close(socket: usize) {
    // SAFETY: the caller gives the socket away.
    drop(unsafe { OwnedFd::from_raw_fd(socket as RawFd) });
}

/// Has `link` be the connection to `to`.
pub(super) fn connect(
    link: &Arc<Link>,
    socket: usize,
    from: Option<SocketAddr>,
    to: SocketAddr,
) -> Result<(), i32> {
    // SAFETY: the caller gives the socket away.
    let socket = unsafe { OwnedFd::from_raw_fd(socket as RawFd) };
    waits_in_no_call(&socket).map_err(number_of)?;
    if let Some(from) = from {
        have(socket.as_raw_fd(), from)?;
    }
    let to = Address::of(to);
    let (at, length) = to.at();
    // SAFETY: an address as long as is said. The socket does not wait in calls.
    if unsafe { libc::connect(socket.as_raw_fd(), at, length) } != 0 {
        match last() {
            errno::EINPROGRESS => {}
            error => return Err(error),
        }
    }
    // In the loop only now: Linux says of a socket that is not connecting yet that it hung up,
    // asked or not, and the loop, hearing that late, would take it for the other side's answer.
    let busy = Busy::looped(socket).map_err(number_of)?;
    // To wait for the answer counts as writing: the socket is not closed meanwhile.
    link.state().writing = true;
    let watch = busy.watch();
    let _ = link.carrier.set(Box::new(Stream(busy)));
    // Linux says the socket can be written once the other side answered, or did not.
    reached_when(&watch, link.clone()).map_err(number_of)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_an_address_crosses_to_linux_and_back_as_it_was() {
        let addresses: [SocketAddr; 3] = [
            "10.0.0.2:443".parse().unwrap(),
            "[2001:db8::7]:53".parse().unwrap(),
            SocketAddrV6::new("fe80::1".parse().unwrap(), 9, 0, 3).into(),
        ];
        for it in addresses {
            assert_eq!(address(&Address::of(it).place), Some(it));
        }
    }
}
