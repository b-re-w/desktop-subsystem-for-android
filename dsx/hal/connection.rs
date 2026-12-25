//! What the host is on the internet by, which the guest shows its apps as its own connection.
//!
//! The guest has no network device. Its apps still ask what carries the network they are on, to
//! wait with a large download for Wi-Fi or to spare one the user pays for by the byte, and are to
//! hear the truth: a computer on a cable is on Ethernet, and one on Wi-Fi is on that Wi-Fi.
//!
//! The host says when something changed; nothing asks it on a timer. How it is asked is its own
//! (`connection.mingw.rs`, `connection.posix.rs`).

use dsx_protocol::control;
use std::io;
use std::net::IpAddr;
use std::sync::mpsc::{self, Sender};
use std::thread;

#[cfg(windows)]
#[path = "connection.mingw.rs"]
mod host;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "connection.posix.rs"]
mod host;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod host {
    //! No guest process runs on these hosts yet, so nobody asks.
    use super::{Connection, Wake};

    pub(super) struct Watch;

    impl Watch {
        pub(super) fn new(_: Wake, _: &str) -> Self {
            Self
        }

        pub(super) fn now(&self) -> Option<Connection> {
            None
        }
    }
}

/// What carries a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carrier {
    Wired,
    Wifi,
    Cellular,
}

/// The most bars a signal has.
pub const MOST_BARS: u8 = 5;

/// An address of the host's on the network of its connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub address: IpAddr,
    /// How many of the address's bits its neighbours share.
    pub prefix: u8,
    /// What the way to everywhere else begins with, when there is one.
    pub gateway: Option<IpAddr>,
}

/// What the host tells of a Wi-Fi beside its name: each is `None` when it does not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Link {
    /// The address of the access point.
    pub bssid: Option<[u8; 6]>,
    /// How strong the signal is, in dBm.
    pub dbm: Option<i32>,
    /// The middle of the channel, in MHz.
    pub mhz: Option<u32>,
    /// How fast it sends, in Mbit/s.
    pub tx_mbps: Option<u32>,
    /// How fast it receives, in Mbit/s.
    pub rx_mbps: Option<u32>,
}

impl Link {
    /// The link without what is another value at nearly every look, only whether it is known.
    fn steady(self) -> (Option<[u8; 6]>, Option<u32>, [bool; 3]) {
        let known = [
            self.dbm.is_some(),
            self.tx_mbps.is_some(),
            self.rx_mbps.is_some(),
        ];
        (self.bssid, self.mhz, known)
    }
}

/// The connection the host reaches the internet by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub carrier: Carrier,
    /// The name of the Wi-Fi network, when the host tells it.
    pub ssid: Option<String>,
    /// How well the signal is heard, from 0 to [`MOST_BARS`], when there is one.
    pub bars: Option<u8>,
    /// The rest of a Wi-Fi's; nothing on any other carrier.
    pub link: Link,
    /// The user pays by how much is sent, or said to be sparing with it.
    pub metered: bool,
    /// It is another provider's network, which may cost more.
    pub roaming: bool,
    pub addresses: Vec<Address>,
    /// The longest packet, in bytes, when it is known.
    pub mtu: Option<u32>,
    /// The user's settings send connections through a proxy on this network, for some
    /// destinations or for all.
    pub proxied: bool,
    /// The DNS servers the host's resolver asks, the first one it asks first. The guest's lookups
    /// go to that resolver, so the guest is not told of them.
    pub dns: Vec<IpAddr>,
}

impl Connection {
    /// Whether one who was told `before` need not hear of this. The signal's strength and the
    /// speeds alone are no news: Android itself tells apps of them when the bars change, for
    /// each word of them wakes every app that follows its network. They are told as they are
    /// then, and whenever anything else is told.
    fn is_no_news_after(&self, before: &Self) -> bool {
        let same = Self {
            link: before.link,
            ..self.clone()
        };
        same == *before && self.link.steady() == before.link.steady()
    }
}

fn bytes(address: IpAddr) -> Vec<u8> {
    match address {
        IpAddr::V4(it) => it.octets().to_vec(),
        IpAddr::V6(it) => it.octets().to_vec(),
    }
}

/// The control message that says so; `None` is a host with no connection.
pub fn to_control(connection: Option<&Connection>) -> control::HostConnection {
    let Some(connection) = connection else {
        return control::HostConnection::default();
    };
    control::HostConnection {
        carrier: match connection.carrier {
            Carrier::Wired => control::ConnectionCarrier::Wired,
            Carrier::Wifi => control::ConnectionCarrier::Wifi,
            Carrier::Cellular => control::ConnectionCarrier::Cellular,
        }
        .into(),
        ssid: connection.ssid.clone().unwrap_or_default(),
        signal_known: connection.bars.is_some(),
        bars: connection.bars.unwrap_or(0).into(),
        metered: connection.metered,
        roaming: connection.roaming,
        addresses: connection
            .addresses
            .iter()
            .map(|it| control::ConnectionAddress {
                address: bytes(it.address),
                prefix: it.prefix.into(),
                gateway: it.gateway.map(bytes).unwrap_or_default(),
            })
            .collect(),
        mtu: connection.mtu.unwrap_or(0),
        proxied: connection.proxied,
        bssid: (connection.link.bssid)
            .map(|it| it.map(|byte| format!("{byte:02x}")).join(":"))
            .unwrap_or_default(),
        rssi_dbm: connection.link.dbm.unwrap_or(0),
        frequency_mhz: connection.link.mhz.unwrap_or(0),
        tx_mbps: connection.link.tx_mbps.unwrap_or(0),
        rx_mbps: connection.link.rx_mbps.unwrap_or(0),
    }
}

enum Word {
    #[cfg_attr(
        not(any(windows, target_os = "linux", target_os = "macos", test)),
        allow(dead_code)
    )]
    Changed,
    End,
}

/// Has the host say that something changed. It may be called on any thread, and returns at once.
#[derive(Clone)]
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos", test)),
    allow(dead_code)
)]
pub(crate) struct Wake(Sender<Word>);

#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos", test)),
    allow(dead_code)
)]
impl Wake {
    pub(crate) fn wake(&self) {
        let _ = self.0.send(Word::Changed);
    }
}

/// Follows the host's connection until it is dropped.
pub struct Follow {
    words: Sender<Word>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Follow {
    /// Calls `changed` with the host's connection, `None` while it has none: once now, and each
    /// time it is another than before. It is called on a thread of this one's. Whether it goes
    /// through a proxy is as the settings of `user` say, by the user's identifier on the host.
    pub fn new(
        user: &str,
        changed: impl FnMut(Option<Connection>) + Send + 'static,
    ) -> io::Result<Self> {
        let user = user.to_owned();
        Self::of(
            move |wake| host::Watch::new(wake, &user),
            host::Watch::now,
            changed,
        )
    }

    fn of<W>(
        watch: impl FnOnce(Wake) -> W + Send + 'static,
        now: impl Fn(&W) -> Option<Connection> + Send + 'static,
        mut changed: impl FnMut(Option<Connection>) + Send + 'static,
    ) -> io::Result<Self> {
        let (words, heard) = mpsc::channel();
        let wake = Wake(words.clone());
        let thread = thread::Builder::new()
            .name("host connection".into())
            .spawn(move || {
                // Before the first look, so that no change is missed.
                let watch = watch(wake);
                let mut told: Option<Option<Connection>> = None;
                loop {
                    let found = now(&watch);
                    let no_news = match (&told, &found) {
                        (Some(Some(before)), Some(found)) => found.is_no_news_after(before),
                        (told, found) => told.as_ref() == Some(found),
                    };
                    if !no_news {
                        changed(found.clone());
                        told = Some(found);
                    }
                    // The host says several things at once when a network comes or goes.
                    let mut word = heard.recv();
                    while let Ok(Word::Changed) = word {
                        match heard.try_recv() {
                            Ok(next) => word = Ok(next),
                            Err(_) => break,
                        }
                    }
                    if !matches!(word, Ok(Word::Changed)) {
                        return;
                    }
                }
            })?;
        Ok(Self {
            words,
            thread: Some(thread),
        })
    }
}

impl Drop for Follow {
    fn drop(&mut self) {
        let _ = self.words.send(Word::End);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn wifi(bars: u8) -> Option<Connection> {
        Some(Connection {
            carrier: Carrier::Wifi,
            ssid: Some("home".into()),
            bars: Some(bars),
            link: Link::default(),
            metered: false,
            roaming: false,
            addresses: Vec::new(),
            mtu: None,
            proxied: false,
            dns: Vec::new(),
        })
    }

    #[test]
    fn fr28_a_change_of_the_hosts_connection_is_told_once_and_nothing_else_is() {
        let connection = Arc::new(Mutex::new(wifi(3)));
        let (wakes, woken) = mpsc::channel();
        let (tell, told) = mpsc::channel();
        let now = connection.clone();
        let follow = Follow::of(
            move |wake| {
                wakes.send(wake).unwrap();
            },
            move |()| now.lock().unwrap().clone(),
            move |it| tell.send(it).unwrap(),
        )
        .unwrap();
        let wait = Duration::from_secs(10);
        let wake = woken.recv_timeout(wait).unwrap();
        assert_eq!(told.recv_timeout(wait), Ok(wifi(3)));

        // Nothing is another than before, so the next thing heard is the change after it.
        wake.wake();
        *connection.lock().unwrap() = wifi(4);
        wake.wake();
        assert_eq!(told.recv_timeout(wait), Ok(wifi(4)));
        *connection.lock().unwrap() = None;
        wake.wake();
        assert_eq!(told.recv_timeout(wait), Ok(None));

        drop(follow);
        assert!(told.recv().is_err(), "nothing is told after the end");
    }

    fn at(bars: u8, link: Link) -> Connection {
        Connection {
            link,
            ..wifi(bars).unwrap()
        }
    }

    const LINK: Link = Link {
        bssid: Some([2, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e]),
        dbm: Some(-57),
        mhz: Some(5180),
        tx_mbps: Some(866),
        rx_mbps: Some(780),
    };

    #[test]
    fn fr28_the_strength_and_the_speeds_are_told_with_the_bars_and_not_by_themselves() {
        let before = at(4, LINK);
        let louder = Link {
            dbm: Some(-61),
            tx_mbps: Some(600),
            rx_mbps: Some(500),
            ..LINK
        };
        assert!(at(4, louder).is_no_news_after(&before));
        assert!(!at(3, louder).is_no_news_after(&before));
        // Another access point of the same network, and another channel of the same one.
        let bssid = Some([2, 0, 0, 0, 0, 1]);
        assert!(!at(4, Link { bssid, ..LINK }).is_no_news_after(&before));
        let mhz = Some(2437);
        assert!(!at(4, Link { mhz, ..LINK }).is_no_news_after(&before));
        // What was not known before is.
        assert!(!before.is_no_news_after(&at(4, Link { dbm: None, ..LINK })));
        assert!(!before.is_no_news_after(&at(4, Link::default())));
    }

    #[test]
    fn fr28_the_guest_is_told_what_the_host_tells_of_the_wifi() {
        let told = to_control(Some(&at(4, LINK)));
        assert_eq!(told.bssid, "02:1a:2b:3c:4d:5e");
        assert_eq!((told.rssi_dbm, told.frequency_mhz), (-57, 5180));
        assert_eq!((told.tx_mbps, told.rx_mbps), (866, 780));
        let told = to_control(Some(&at(4, Link::default())));
        assert_eq!(told.bssid, "");
        assert_eq!((told.rssi_dbm, told.frequency_mhz), (0, 0));
        assert_eq!((told.tx_mbps, told.rx_mbps), (0, 0));
    }
}
