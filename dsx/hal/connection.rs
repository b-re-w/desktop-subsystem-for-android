//! What the host is on the internet by, which the guest shows its apps as its own connection.
//!
//! The guest has no network device. Its apps still ask what carries the network they are on, to
//! wait with a large download for Wi-Fi or to spare one the user pays for by the byte, and are to
//! hear the truth: a computer on a cable is on Ethernet, and one on Wi-Fi is on that Wi-Fi.
//!
//! The host says when something changed; nothing asks it on a timer. How it is asked is its own
//! (`connection.mingw.rs`).

use dsx_protocol::control;
use std::io;
use std::net::IpAddr;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

#[cfg(windows)]
#[path = "connection.mingw.rs"]
mod host;
#[cfg(not(windows))]
mod host {
    //! No guest process runs on these hosts yet, so nobody asks.
    use super::{Back, Connection, Wake};

    /// These hosts tell of their networks, which [`super::Online`] hears, and of nothing more.
    pub(super) struct Internet;

    impl Internet {
        pub(super) fn new(_: Back) -> Self {
            Self
        }
    }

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

/// The connection the host reaches the internet by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub carrier: Carrier,
    /// The name of the Wi-Fi network, when the host tells it.
    pub ssid: Option<String>,
    /// How well the signal is heard, from 0 to [`MOST_BARS`], when there is one.
    pub bars: Option<u8>,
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
    }
}

type Back = Arc<dyn Fn() + Send + Sync>;

/// Hears when the host may reach the internet again, until it is dropped: what failed for want
/// of a network is worth another try then.
pub struct Online {
    _networks: dsx_kernel::networks::Networks,
    _internet: host::Internet,
}

impl Online {
    /// `back` is called, on a thread of the host's, each time a network that leads out comes or
    /// changes, and, on a host that says so, when the internet is reached through one again. It
    /// may be called more than once for one of them, and is not called when a network goes.
    pub fn new(back: impl Fn() + Send + Sync + 'static) -> Self {
        let back: Back = Arc::new(back);
        Self {
            _networks: dsx_kernel::networks::Networks::leading_out({
                let back = back.clone();
                move || back()
            }),
            _internet: host::Internet::new(back),
        }
    }
}

enum Word {
    // No other host says so yet.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    Changed,
    End,
}

/// Has the host say that something changed. It may be called on any thread, and returns at once.
#[derive(Clone)]
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) struct Wake(Sender<Word>);

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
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
                let mut told = None;
                loop {
                    let found = now(&watch);
                    if told.as_ref() != Some(&found) {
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
            metered: false,
            roaming: false,
            addresses: Vec::new(),
            mtu: None,
            proxied: false,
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
}
