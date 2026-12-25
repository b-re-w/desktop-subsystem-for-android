//! What Linux says of a Wi-Fi the host is on (nl80211, over generic netlink), which any program may
//! ask: its name, its access point, its signal, its channel and its speeds.
//!
//! Linux tells a socket in the group for it when a network is joined or left, when another access
//! point of it is taken, and when the signal crosses what the program that joined it set. The
//! signal is not told of else: who wants each change of it hears that program.

use super::{ask, attributes, netlink, word, NLM_F_DUMP};
use crate::links::{hear, Hearing};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

const NLM_F_ACK: u16 = 4;
/// The header of generic netlink before the attributes: a command, a version, and nothing.
const GENERIC: usize = 4;
/// Where the kernel says which number a part of it has (`linux/genetlink.h`).
const GENL_ID_CTRL: u16 = 16;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;
const CTRL_ATTR_MCAST_GROUPS: u16 = 7;
const CTRL_ATTR_MCAST_GRP_NAME: u16 = 1;
const CTRL_ATTR_MCAST_GRP_ID: u16 = 2;
/// The commands and the attributes of nl80211 (`linux/nl80211.h`).
const GET_INTERFACE: u8 = 5;
const NEW_INTERFACE: u8 = 7;
const GET_STATION: u8 = 17;
const NEW_STATION: u8 = 19;
const ATTR_IFINDEX: u16 = 3;
const ATTR_MAC: u16 = 6;
const ATTR_STA_INFO: u16 = 21;
const ATTR_WIPHY_FREQ: u16 = 38;
const ATTR_SSID: u16 = 52;
const ATTR_MLO_LINKS: u16 = 312;
const STA_INFO_SIGNAL: u16 = 7;
const STA_INFO_TX_BITRATE: u16 = 8;
const STA_INFO_SIGNAL_AVG: u16 = 13;
const STA_INFO_RX_BITRATE: u16 = 14;
const RATE_INFO_BITRATE: u16 = 1;
const RATE_INFO_BITRATE32: u16 = 5;

/// A Wi-Fi the host is on. What Linux or the driver does not say is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Joined {
    pub ssid: Option<String>,
    /// The address of the access point.
    pub bssid: Option<[u8; 6]>,
    /// How strong the signal is, in dBm.
    pub dbm: Option<i32>,
    /// The middle of the channel, in MHz.
    pub mhz: Option<u32>,
    /// How fast it sends and receives, in Mbit/s.
    pub tx_mbps: Option<u32>,
    pub rx_mbps: Option<u32>,
}

/// The host's wireless networks, followed until this is dropped.
pub struct Wireless {
    /// The number nl80211 has in this kernel.
    family: u16,
    _hearing: Hearing,
}

impl Wireless {
    /// `changed` is called, on the loop's thread, when [`Wireless::joined`] may say something else
    /// than before. A kernel without a wireless device has no such part, which is an error.
    pub fn new(changed: impl Fn() + Send + 'static) -> io::Result<Self> {
        let fd = netlink(libc::NETLINK_GENERIC, 0, true)?;
        let (family, group) = {
            let asking = netlink(libc::NETLINK_GENERIC, 0, false)?;
            let mut body = vec![CTRL_CMD_GETFAMILY, 1, 0, 0];
            put(&mut body, CTRL_ATTR_FAMILY_NAME, b"nl80211\0");
            (ask(asking.as_raw_fd(), GENL_ID_CTRL, NLM_F_ACK, &body, 1)?.iter())
                .find_map(|(_, body)| family(body))
                .ok_or(io::Error::other(
                    "this kernel tells of no wireless networks",
                ))?
        };
        join(&fd, group)?;
        let hearing = hear(fd, move |fd| {
            take_all(fd);
            changed();
            true
        })?;
        Ok(Self {
            family,
            _hearing: hearing,
        })
    }

    /// The Wi-Fi that the host's network `index` is on.
    pub fn joined(&self, index: u32) -> io::Result<Joined> {
        let fd = netlink(libc::NETLINK_GENERIC, 0, false)?;
        let request = |command| {
            let mut body = vec![command, 0, 0, 0];
            put(&mut body, ATTR_IFINDEX, &index.to_ne_bytes());
            body
        };
        let fd = fd.as_raw_fd();
        let mut found = Joined::default();
        for (_, body) in ask(fd, self.family, NLM_F_ACK, &request(GET_INTERFACE), 1)? {
            interface(&body, &mut found);
        }
        // Of a network it joined, the host knows one other: the access point.
        for (_, body) in ask(fd, self.family, NLM_F_DUMP, &request(GET_STATION), 2)? {
            station(&body, &mut found);
        }
        Ok(found)
    }
}

/// Has the socket hear `group`.
fn join(fd: &OwnedFd, group: u32) -> io::Result<()> {
    // SAFETY: a number of the size given.
    let joined = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_NETLINK,
            libc::NETLINK_ADD_MEMBERSHIP,
            std::ptr::from_ref(&group).cast(),
            size_of::<u32>() as libc::socklen_t,
        )
    };
    if joined == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Takes what came, all of which is news whatever it says, so that the next is heard. Linux says
/// it dropped some when it had too much: that is news too.
fn take_all(fd: RawFd) {
    let mut room = [0u8; 4096];
    loop {
        // SAFETY: room of the size given.
        let got =
            unsafe { libc::recv(fd, room.as_mut_ptr().cast(), room.len(), libc::MSG_DONTWAIT) };
        if got <= 0 && io::Error::last_os_error().raw_os_error() != Some(libc::ENOBUFS) {
            return;
        }
    }
}

/// Adds an attribute to a request.
fn put(body: &mut Vec<u8>, kind: u16, data: &[u8]) {
    body.extend_from_slice(&((4 + data.len()) as u16).to_ne_bytes());
    body.extend_from_slice(&kind.to_ne_bytes());
    body.extend_from_slice(data);
    body.resize(body.len().next_multiple_of(4), 0);
}

/// The number of nl80211, and of its group that is told of networks joined and left.
fn family(body: &[u8]) -> Option<(u16, u32)> {
    let found = attributes(body, GENERIC);
    let number = u16::from_ne_bytes(found.get(&CTRL_ATTR_FAMILY_ID)?.get(..2)?.try_into().ok()?);
    let group = attributes(found.get(&CTRL_ATTR_MCAST_GROUPS)?, 0)
        .values()
        .map(|group| attributes(group, 0))
        .find(|group| {
            (group.get(&CTRL_ATTR_MCAST_GRP_NAME)).is_some_and(|name| name.starts_with(b"mlme\0"))
        })
        .and_then(|group| word(group.get(&CTRL_ATTR_MCAST_GRP_ID)))?;
    Some((number, group))
}

/// What Linux says of the network itself: its name and its channel.
fn interface(body: &[u8], found: &mut Joined) {
    if body.first() != Some(&NEW_INTERFACE) {
        return;
    }
    let said = attributes(body, GENERIC);
    // A name is any bytes; one that is no text cannot be told as one. A hidden one is zeros.
    found.ssid = (said.get(&ATTR_SSID))
        .filter(|name| name.iter().any(|byte| *byte != 0))
        .and_then(|name| String::from_utf8(name.to_vec()).ok());
    found.mhz = word(said.get(&ATTR_WIPHY_FREQ)).or_else(|| {
        // One that is reached over several channels at once says each; the first speaks for it.
        let links = attributes(said.get(&ATTR_MLO_LINKS)?, 0);
        let first = links.iter().min_by_key(|link| *link.0)?.1;
        word(attributes(first, 0).get(&ATTR_WIPHY_FREQ))
    });
}

/// What Linux says of the access point.
fn station(body: &[u8], found: &mut Joined) {
    if body.first() != Some(&NEW_STATION) {
        return;
    }
    let said = attributes(body, GENERIC);
    found.bssid = said.get(&ATTR_MAC).and_then(|it| (*it).try_into().ok());
    let Some(of_it) = said.get(&ATTR_STA_INFO).map(|it| attributes(it, 0)) else {
        return;
    };
    // The middle of the last ones where the driver has it, as the last alone jumps about.
    found.dbm = (of_it.get(&STA_INFO_SIGNAL_AVG))
        .or(of_it.get(&STA_INFO_SIGNAL))
        .and_then(|it| it.first())
        .map(|it| i32::from(*it as i8))
        .filter(|it| *it < 0);
    found.tx_mbps = of_it.get(&STA_INFO_TX_BITRATE).and_then(|it| speed(it));
    found.rx_mbps = of_it.get(&STA_INFO_RX_BITRATE).and_then(|it| speed(it));
}

/// Linux counts a speed in tenths of a Mbit/s, in two bytes where it fits and in four.
fn speed(rate: &[u8]) -> Option<u32> {
    let said = attributes(rate, 0);
    let tenths = word(said.get(&RATE_INFO_BITRATE32)).or_else(|| {
        let short = said.get(&RATE_INFO_BITRATE)?.get(..2)?;
        Some(u16::from_ne_bytes(short.try_into().ok()?).into())
    })?;
    Some(tenths / 10).filter(|it| *it > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(command: u8, attributes: &[(u16, &[u8])]) -> Vec<u8> {
        let mut body = vec![command, 1, 0, 0];
        for (kind, data) in attributes {
            put(&mut body, *kind, data);
        }
        body
    }

    fn nested(attributes: &[(u16, &[u8])]) -> Vec<u8> {
        message(0, attributes)[GENERIC..].to_vec()
    }

    #[test]
    fn fr28_the_wifi_the_host_is_on_reads_as_linux_says_it() {
        let mut found = Joined::default();
        let mhz = 5180u32.to_ne_bytes();
        interface(
            &message(
                NEW_INTERFACE,
                &[(ATTR_SSID, b"home"), (ATTR_WIPHY_FREQ, &mhz)],
            ),
            &mut found,
        );
        let tx = nested(&[
            (RATE_INFO_BITRATE, &8667u16.to_ne_bytes()),
            (RATE_INFO_BITRATE32, &8667u32.to_ne_bytes()),
        ]);
        let rx = nested(&[(RATE_INFO_BITRATE, &7800u16.to_ne_bytes())]);
        let access_point = nested(&[
            (STA_INFO_SIGNAL, &[-60i8 as u8]),
            (STA_INFO_SIGNAL_AVG, &[-57i8 as u8]),
            (STA_INFO_TX_BITRATE, &tx),
            (STA_INFO_RX_BITRATE, &rx),
        ]);
        let bssid = [2, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e];
        station(
            &message(
                NEW_STATION,
                &[(ATTR_MAC, &bssid), (ATTR_STA_INFO, &access_point)],
            ),
            &mut found,
        );
        let expected = Joined {
            ssid: Some("home".into()),
            bssid: Some(bssid),
            dbm: Some(-57),
            mhz: Some(5180),
            tx_mbps: Some(866),
            rx_mbps: Some(780),
        };
        assert_eq!(found, expected);
    }

    #[test]
    fn fr28_what_linux_does_not_say_of_the_wifi_is_not_made_up() {
        let mut found = Joined::default();
        interface(&message(NEW_INTERFACE, &[(ATTR_SSID, &[0; 6])]), &mut found);
        station(&message(NEW_STATION, &[]), &mut found);
        assert_eq!(found, Joined::default());
        interface(
            &message(NEW_INTERFACE, &[(ATTR_SSID, &[0xff, 0xfe])]),
            &mut found,
        );
        assert_eq!(found.ssid, None);

        // Reached over two channels at once, each of which has its own.
        let link = |mhz: u32| nested(&[(ATTR_WIPHY_FREQ, &mhz.to_ne_bytes())]);
        let links = nested(&[(1, &link(5180)), (2, &link(6135))]);
        interface(
            &message(NEW_INTERFACE, &[(ATTR_MLO_LINKS, &links)]),
            &mut found,
        );
        assert_eq!(found.mhz, Some(5180));
    }

    #[test]
    fn fr28_the_group_that_hears_of_networks_joined_is_found_by_its_name() {
        let group = |name: &[u8], number: u32| {
            nested(&[
                (CTRL_ATTR_MCAST_GRP_NAME, name),
                (CTRL_ATTR_MCAST_GRP_ID, &number.to_ne_bytes()),
            ])
        };
        let groups = nested(&[(1, &group(b"scan\0", 7)), (2, &group(b"mlme\0", 9))]);
        let number = 28u16.to_ne_bytes();
        let said = [
            (CTRL_ATTR_FAMILY_ID, &number[..]),
            (CTRL_ATTR_MCAST_GROUPS, &groups),
        ];
        assert_eq!(family(&message(1, &said)), Some((28, 9)));
        assert_eq!(family(&message(1, &said[..1])), None);
    }

    #[test]
    fn fr28_the_kernel_is_asked_for_its_wireless_networks_and_answers() {
        // Whether the computer has a wireless device is its own; without one, the kernel says so.
        match Wireless::new(|| {}) {
            // The loopback network is on no Wi-Fi.
            Ok(wireless) => assert!(wireless.joined(1).is_err()),
            Err(why) => assert_eq!(why.raw_os_error(), Some(libc::ENOENT), "{why}"),
        }
    }
}
