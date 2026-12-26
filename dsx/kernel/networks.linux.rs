//! What Linux says of its networks, over its routing socket (rtnetlink).
//!
//! Linux says what it has when asked (a dump of its networks, their addresses and their routes),
//! and tells a socket that joined its groups of every change: the loop says when such news came,
//! and nothing looks on a timer.

use super::{Kind, Network};
use crate::links::host::{checked, Busy};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;

#[path = "wireless.linux.rs"]
pub mod wireless;

type Changed = Box<dyn Fn() + Send + Sync>;

/// The kinds of messages and the flags of rtnetlink (`linux/rtnetlink.h`, `linux/netlink.h`).
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_DUMP: u16 = 0x300;
const RTM_NEWLINK: u16 = 16;
const RTM_GETLINK: u16 = 18;
const RTM_NEWADDR: u16 = 20;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;
const RTM_GETROUTE: u16 = 26;
/// The groups whose news this hears: networks, and the addresses and routes of IPv4 and IPv6.
const GROUPS: u32 = 0x1 | 0x10 | 0x40 | 0x100 | 0x400;
/// Attributes of a network, of an address and of a route.
const IFLA_IFNAME: u16 = 3;
const IFLA_MTU: u16 = 4;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_FLAGS: u16 = 8;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_PRIORITY: u16 = 6;
const RTA_TABLE: u16 = 15;
/// What Linux says of an address.
const IFA_F_TEMPORARY: u32 = 0x01;
const IFA_F_DADFAILED: u32 = 0x08;
const IFA_F_DEPRECATED: u32 = 0x20;
const IFA_F_TENTATIVE: u32 = 0x40;
/// What a network is reached by (`ARPHRD_*`).
const ARPHRD_PPP: u16 = 512;
const ARPHRD_RAWIP: u16 = 519;
const ARPHRD_LOOPBACK: u16 = 772;
const RT_TABLE_MAIN: u32 = 254;
const RTN_UNICAST: u8 = 1;
/// How long the headers before the attributes are: a message's, a network's, an address's and a
/// route's.
const MESSAGE: usize = 16;
const LINK: usize = 16;
const ADDRESS: usize = 8;
const ROUTE: usize = 12;

/// A routing socket of this process's, which waits in calls unless `at_once`.
fn routing(groups: u32, at_once: bool) -> io::Result<OwnedFd> {
    netlink(libc::NETLINK_ROUTE, groups, at_once)
}

/// A socket to the part of the kernel that `protocol` names, as [`routing`] makes its own.
fn netlink(protocol: libc::c_int, groups: u32, at_once: bool) -> io::Result<OwnedFd> {
    let kind = libc::SOCK_RAW | libc::SOCK_CLOEXEC | if at_once { libc::SOCK_NONBLOCK } else { 0 };
    // SAFETY: plain values.
    let fd = unsafe { libc::socket(libc::AF_NETLINK, kind, protocol) };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: zeros are an address of this process's, which joins `groups`.
    let mut at: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    at.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    at.nl_groups = groups;
    // SAFETY: an address as long as is said.
    let bound = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            std::ptr::from_ref(&at).cast(),
            size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if bound == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

/// Has the host call when an address, a route or a network changes.
pub(super) struct Watch(Busy);

impl Watch {
    pub(super) fn new(changed: Changed) -> io::Result<Self> {
        let busy = Busy::new(routing(GROUPS, true)?)?;
        let changed: Arc<Changed> = Arc::new(changed);
        heard(&busy.watch(), changed)?;
        Ok(Self(busy))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // What waits ends as given up, and nobody is called any more.
        self.0.close();
    }
}

/// Has the loop call `changed` once news came, and then wait again.
fn heard(watch: &Arc<crate::links::host::Watch>, changed: Arc<Changed>) -> io::Result<()> {
    let again = watch.clone();
    watch.when(
        false,
        Box::new(move |ready| {
            if !ready {
                return;
            }
            // What came is all news of a change, whatever it says; it is taken so that the next
            // is heard. Linux says it dropped some when it had too much: that is news too.
            let mut room = [0u8; 8192];
            while let Some(Ok(_) | Err(libc::ENOBUFS)) = again.with(|fd| {
                // SAFETY: room of the size given.
                checked(unsafe {
                    libc::recv(fd, room.as_mut_ptr().cast(), room.len(), libc::MSG_DONTWAIT)
                })
            }) {}
            changed();
            let _ = heard(&again, changed);
        }),
    )
}

/// The messages Linux answers a dump of `kind` with, each its kind and what follows its header.
fn dump(fd: RawFd, kind: u16, body: usize, sequence: u32) -> io::Result<Vec<(u16, Vec<u8>)>> {
    ask(fd, kind, NLM_F_DUMP, &vec![0; body], sequence)
}

/// The messages Linux answers a request of `kind` with, which has `flags` and `body`: up to the
/// end of a dump, or to the word that the request was done, which `NLM_F_ACK` asks for.
fn ask(
    fd: RawFd,
    kind: u16,
    flags: u16,
    body: &[u8],
    sequence: u32,
) -> io::Result<Vec<(u16, Vec<u8>)>> {
    let length = MESSAGE + body.len();
    let mut request = vec![0u8; MESSAGE];
    request[..4].copy_from_slice(&(length as u32).to_ne_bytes());
    request[4..6].copy_from_slice(&kind.to_ne_bytes());
    request[6..8].copy_from_slice(&(NLM_F_REQUEST | flags).to_ne_bytes());
    request[8..12].copy_from_slice(&sequence.to_ne_bytes());
    request.extend_from_slice(body);
    // SAFETY: the request is as long as is said; the kernel is its address.
    checked(unsafe { libc::send(fd, request.as_ptr().cast(), length, 0) })
        .map_err(io::Error::from_raw_os_error)?;
    let mut found = Vec::new();
    let mut room = vec![0u8; 32 * 1024];
    loop {
        // SAFETY: room of the size given. Linux answers at once.
        let got = checked(unsafe { libc::recv(fd, room.as_mut_ptr().cast(), room.len(), 0) })
            .map_err(io::Error::from_raw_os_error)?;
        for (kind, flags_sequence, body) in messages(&room[..got]) {
            if flags_sequence != sequence {
                continue;
            }
            match kind {
                NLMSG_DONE => return Ok(found),
                NLMSG_ERROR => {
                    let error = body.get(..4).map_or(0, |it| {
                        i32::from_ne_bytes(it.try_into().unwrap_or_default())
                    });
                    if error != 0 {
                        return Err(io::Error::from_raw_os_error(-error));
                    }
                    return Ok(found);
                }
                kind => found.push((kind, body.to_vec())),
            }
        }
    }
}

/// The messages in `bytes`: each its kind, its sequence number and what follows its header.
fn messages(bytes: &[u8]) -> impl Iterator<Item = (u16, u32, &[u8])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let head = bytes.get(at..at + MESSAGE)?;
        let length = u32::from_ne_bytes(head[..4].try_into().ok()?) as usize;
        let kind = u16::from_ne_bytes(head[4..6].try_into().ok()?);
        let sequence = u32::from_ne_bytes(head[8..12].try_into().ok()?);
        let body = bytes.get(at + MESSAGE..at + length.max(MESSAGE))?;
        at += length.max(MESSAGE).next_multiple_of(4);
        Some((kind, sequence, body))
    })
}

/// The attributes of a message whose header before them is `skip` bytes long: each its kind and
/// its data.
fn attributes(body: &[u8], skip: usize) -> HashMap<u16, &[u8]> {
    let mut found = HashMap::new();
    let mut at = skip;
    while let Some(head) = body.get(at..at + 4) {
        let length = usize::from(u16::from_ne_bytes([head[0], head[1]]));
        let kind = u16::from_ne_bytes([head[2], head[3]]) & 0x3fff;
        let Some(data) = body.get(at + 4..at + length.max(4)) else {
            break;
        };
        found.entry(kind).or_insert(data);
        at += length.max(4).next_multiple_of(4);
    }
    found
}

fn word(data: Option<&&[u8]>) -> Option<u32> {
    Some(u32::from_ne_bytes(data?.get(..4)?.try_into().ok()?))
}

fn ip(data: &[u8]) -> Option<IpAddr> {
    match data.len() {
        4 => Some(Ipv4Addr::from(<[u8; 4]>::try_from(data).ok()?).into()),
        16 => Some(Ipv6Addr::from(<[u8; 16]>::try_from(data).ok()?).into()),
        _ => None,
    }
}

/// A network as Linux says it.
struct Link {
    kind: Kind,
    mtu: u32,
    up: bool,
}

fn link(body: &[u8]) -> Option<(u32, Link)> {
    let header = body.get(..LINK)?;
    let reached_by = u16::from_ne_bytes([header[2], header[3]]);
    let index = u32::from_ne_bytes(header[4..8].try_into().ok()?);
    let flags = u32::from_ne_bytes(header[8..12].try_into().ok()?);
    let found = attributes(body, LINK);
    let name = found
        .get(&IFLA_IFNAME)
        .map(|it| String::from_utf8_lossy(it.split(|byte| *byte == 0).next().unwrap_or_default()))
        .unwrap_or_default();
    let up = flags & libc::IFF_UP as u32 != 0
        && flags & libc::IFF_RUNNING as u32 != 0
        && flags & libc::IFF_LOOPBACK as u32 == 0
        && reached_by != ARPHRD_LOOPBACK;
    Some((
        index,
        Link {
            kind: kind_of(reached_by, &name),
            mtu: word(found.get(&IFLA_MTU)).unwrap_or(1500),
            up,
        },
    ))
}

/// What carries a network. Linux says a network of Wi-Fi is one under its folder of such
/// devices; where that folder cannot be seen, a network is taken as wired.
fn kind_of(reached_by: u16, name: &str) -> Kind {
    if matches!(reached_by, ARPHRD_RAWIP | ARPHRD_PPP) || name.starts_with("wwan") {
        return Kind::Cellular;
    }
    let devices = std::path::Path::new("/sys/class/net").join(name);
    if !name.is_empty() && !name.contains('/') && devices.join("wireless").exists() {
        return Kind::Wifi;
    }
    Kind::Wired
}

/// A way to everywhere else: its network, its gateway and what it costs.
fn default_route(body: &[u8]) -> Option<(u32, Option<IpAddr>, u32)> {
    let header = body.get(..ROUTE)?;
    let (destination_length, table, kind) = (header[1], header[4], header[7]);
    let found = attributes(body, ROUTE);
    let table = word(found.get(&RTA_TABLE)).unwrap_or(u32::from(table));
    if destination_length != 0 || table != RT_TABLE_MAIN || kind != RTN_UNICAST {
        return None;
    }
    let network = word(found.get(&RTA_OIF))?;
    let gateway = found.get(&RTA_GATEWAY).and_then(|it| ip(it));
    Some((
        network,
        gateway,
        word(found.get(&RTA_PRIORITY)).unwrap_or(0),
    ))
}

/// The address a message is about, on this side.
fn local(found: &HashMap<u16, &[u8]>) -> Option<IpAddr> {
    // IPv4 names this side as the local address; IPv6 has only the one.
    ip(found.get(&IFA_LOCAL).or(found.get(&IFA_ADDRESS))?)
}

pub(super) fn own_addresses() -> io::Result<Vec<IpAddr>> {
    let fd = routing(0, false)?;
    Ok(dump(fd.as_raw_fd(), RTM_GETADDR, ADDRESS, 1)?
        .into_iter()
        .filter(|(kind, _)| *kind == RTM_NEWADDR)
        .filter_map(|(_, body)| local(&attributes(&body, ADDRESS)))
        .collect())
}

/// An address of a network: the address, how long its prefix is, its network, and what Linux
/// says of it. `None` for one that programs cannot use yet, or never.
fn address(body: &[u8]) -> Option<(IpAddr, u8, u32, u32)> {
    let header = body.get(..ADDRESS)?;
    let prefix = header[1];
    let index = u32::from_ne_bytes(header[4..8].try_into().ok()?);
    let found = attributes(body, ADDRESS);
    let flags = word(found.get(&IFA_FLAGS)).unwrap_or(u32::from(header[2]));
    if flags & (IFA_F_TENTATIVE | IFA_F_DADFAILED) != 0 {
        return None;
    }
    Some((local(&found)?, prefix, index, flags))
}

pub(super) fn now() -> io::Result<Vec<Network>> {
    let fd = routing(0, false)?;
    let fd = fd.as_raw_fd();
    let links: HashMap<u32, Link> = dump(fd, RTM_GETLINK, LINK, 1)?
        .into_iter()
        .filter(|(kind, _)| *kind == RTM_NEWLINK)
        .filter_map(|(_, body)| link(&body))
        .collect();
    let routes: Vec<_> = dump(fd, RTM_GETROUTE, ROUTE, 2)?
        .into_iter()
        .filter(|(kind, _)| *kind == RTM_NEWROUTE)
        .filter_map(|(_, body)| default_route(&body))
        .collect();
    let mut found = Vec::new();
    for (kind, body) in dump(fd, RTM_GETADDR, ADDRESS, 3)? {
        let Some((address, prefix, index, flags)) = (kind == RTM_NEWADDR)
            .then(|| self::address(&body))
            .flatten()
        else {
            continue;
        };
        let Some(link) = links.get(&index).filter(|link| link.up) else {
            continue;
        };
        let ways = routes.iter().filter(|route| route.0 == index);
        let gateway = (ways.clone())
            .filter_map(|route| route.1)
            .find(|gateway| gateway.is_ipv4() == address.is_ipv4());
        // The internet is behind a gateway, and the host takes the way that costs less.
        let order = (
            gateway.is_none(),
            ways.map(|route| route.2).min().unwrap_or(u32::MAX),
            index,
        );
        found.push((
            order,
            Network {
                address,
                prefix,
                index,
                mtu: link.mtu,
                kind: link.kind,
                gateway,
                temporary: address.is_ipv6() && flags & IFA_F_TEMPORARY != 0,
                deprecated: flags & IFA_F_DEPRECATED != 0,
            },
        ));
    }
    found.sort_by_key(|it| it.0);
    Ok(found.into_iter().map(|it| it.1).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attribute(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&((4 + data.len()) as u16).to_ne_bytes());
        bytes.extend_from_slice(&kind.to_ne_bytes());
        bytes.extend_from_slice(data);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        bytes
    }

    #[test]
    fn fr49_an_address_linux_tells_of_reads_as_a_network_address() {
        let mut body = vec![libc::AF_INET as u8, 24, 0, 0];
        body.extend_from_slice(&7u32.to_ne_bytes());
        body.extend(attribute(IFA_ADDRESS, &[192, 168, 1, 255]));
        body.extend(attribute(IFA_LOCAL, &[192, 168, 1, 20]));
        body.extend(attribute(IFA_FLAGS, &IFA_F_DEPRECATED.to_ne_bytes()));
        let (at, prefix, index, flags) = address(&body).unwrap();
        assert_eq!(at, IpAddr::from([192, 168, 1, 20]));
        assert_eq!((prefix, index), (24, 7));
        assert_ne!(flags & IFA_F_DEPRECATED, 0);

        // One that is still being checked is nobody's yet.
        let mut tentative = body[..ADDRESS].to_vec();
        tentative.extend(attribute(
            IFA_ADDRESS,
            &[0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        ));
        tentative.extend(attribute(IFA_FLAGS, &IFA_F_TENTATIVE.to_ne_bytes()));
        assert!(address(&tentative).is_none());
    }

    #[test]
    fn fr49_a_default_route_says_its_network_gateway_and_cost() {
        let mut body = vec![
            libc::AF_INET as u8,
            0,
            0,
            0,
            RT_TABLE_MAIN as u8,
            0,
            0,
            RTN_UNICAST,
        ];
        body.extend_from_slice(&0u32.to_ne_bytes());
        body.extend(attribute(RTA_OIF, &3u32.to_ne_bytes()));
        body.extend(attribute(RTA_GATEWAY, &[192, 168, 1, 1]));
        body.extend(attribute(RTA_PRIORITY, &100u32.to_ne_bytes()));
        assert_eq!(
            default_route(&body),
            Some((3, Some(IpAddr::from([192, 168, 1, 1])), 100))
        );
        // A route to one network is no way to everywhere else.
        body[1] = 24;
        assert_eq!(default_route(&body), None);
    }

    #[test]
    fn fr49_messages_follow_one_another_four_bytes_aligned() {
        let mut bytes = Vec::new();
        for (kind, length) in [(RTM_NEWADDR, MESSAGE + 3), (NLMSG_DONE, MESSAGE)] {
            let mut head = vec![0u8; MESSAGE];
            head[..4].copy_from_slice(&(length as u32).to_ne_bytes());
            head[4..6].copy_from_slice(&kind.to_ne_bytes());
            head[8..12].copy_from_slice(&9u32.to_ne_bytes());
            bytes.extend(head);
            bytes.resize(bytes.len() + (length - MESSAGE), 1);
            bytes.resize(bytes.len().next_multiple_of(4), 0);
        }
        let read: Vec<_> = messages(&bytes)
            .map(|(kind, sequence, body)| (kind, sequence, body.len()))
            .collect();
        assert_eq!(read, [(RTM_NEWADDR, 9, 3), (NLMSG_DONE, 9, 0)]);
    }
}
