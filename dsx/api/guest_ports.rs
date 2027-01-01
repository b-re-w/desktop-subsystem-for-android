//! The guest's ports, TCP and UDP, the host's programs reach at the host's localhost: what the user chose
//! for each, by whose port it is and its number, and the list the settings show.
//!
//! The subsystem says whether a port is open until the user says otherwise, who a port belongs to
//! (an Android app, a distribution), and where the choices are kept. The kernel's process opens
//! and closes the ports, by the rule made here ([`rule`]).

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use dsx_protocol::host_api::types::{
    envelope, request, GuestPort, GuestPorts, LocalhostPort, LocalhostPorts, SetGuestPort,
    WatchGuestPorts,
};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

/// Asks for the list of the guest's ports, now and each time any of them changed.
pub fn watch() -> request::Body {
    request::Body::WatchGuestPorts(WatchGuestPorts {})
}

/// The frame that tells a watcher the list as it is.
pub fn told(ports: Vec<GuestPort>) -> envelope::Body {
    envelope::Body::GuestPorts(GuestPorts { ports })
}

/// The list that `frame` tells a watcher, if it is one of those.
pub fn of_told(frame: envelope::Body) -> Option<Vec<GuestPort>> {
    match frame {
        envelope::Body::GuestPorts(told) => Some(told.ports),
        _ => None,
    }
}

/// A port of the guest. A number alone is a TCP port's, and so is one that was kept before there were
/// others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Port {
    pub number: u16,
    pub udp: bool,
}

impl From<u16> for Port {
    fn from(number: u16) -> Port {
        Port { number, udp: false }
    }
}

/// `3000`, and `3000/udp` for one of UDP.
impl fmt::Display for Port {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.number, if self.udp { "/udp" } else { "" })
    }
}

/// As it is shown, or with `/tcp`.
impl FromStr for Port {
    type Err = String;

    fn from_str(text: &str) -> Result<Port, String> {
        let (number, udp) = match text.split_once('/') {
            None => (text, false),
            Some((number, "tcp")) => (number, false),
            Some((number, "udp")) => (number, true),
            Some(_) => return Err(format!("a port is of tcp or of udp, not {text}")),
        };
        match number.parse() {
            Ok(number) if number != 0 => Ok(Port { number, udp }),
            _ => Err(format!("a port is a number from 1 to 65535, not {text}")),
        }
    }
}

impl Serialize for Port {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Port {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Port, D::Error> {
        String::deserialize(from)?
            .parse()
            .map_err(de::Error::custom)
    }
}

/// What the user chose for one port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub open: bool,
    /// The host's port to reach it at while it is open; `None` for the same number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_port: Option<u16>,
}

impl Choice {
    /// What is so while the user chose nothing.
    pub fn default_of(open: bool) -> Choice {
        Choice {
            open,
            host_port: None,
        }
    }

    /// The host's port it stands for, where the guest's is `port`.
    pub fn at_host(self, port: u16) -> u16 {
        self.host_port.unwrap_or(port)
    }
}

/// The port and the choice `set` asks for, or why it asks for none.
pub fn asked(set: &SetGuestPort) -> Result<(Port, Choice), String> {
    let number = |it: u32| {
        u16::try_from(it).map_err(|_| format!("a port is a number from 1 to 65535, not {it}"))
    };
    let port = number(set.port)?;
    if port == 0 {
        return Err("a port is a number from 1 to 65535, not 0".into());
    }
    let host_port = number(set.host_port)?;
    Ok((
        Port {
            number: port,
            udp: set.udp,
        },
        Choice {
            open: set.open,
            host_port: (host_port != 0 && host_port != port).then_some(host_port),
        },
    ))
}

/// What a user chose for the guest's ports, by owner and port. What is not here is as the
/// subsystem has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Choices(BTreeMap<String, BTreeMap<Port, Choice>>);

impl Choices {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, owner: &str, port: impl Into<Port>) -> Option<Choice> {
        self.0.get(owner)?.get(&port.into()).copied()
    }

    /// Keeps `choice` for the port `port` of `owner`. One that is as the port is without it is
    /// forgotten instead.
    pub fn set(
        &mut self,
        owner: &str,
        port: impl Into<Port>,
        choice: Choice,
        open_by_default: bool,
    ) {
        let port = port.into();
        if choice != Choice::default_of(open_by_default) {
            self.0.entry(owner.into()).or_default().insert(port, choice);
        } else if let Some(ports) = self.0.get_mut(owner) {
            ports.remove(&port);
            if ports.is_empty() {
                self.0.remove(owner);
            }
        }
    }

    /// Forgets every choice for `owner`; whether there was one.
    pub fn forget(&mut self, owner: &str) -> bool {
        self.0.remove(owner).is_some()
    }

    /// Whose ports there are choices for.
    pub fn owners(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// The ports of `owner` there is a choice for, in order.
    pub fn of(&self, owner: &str) -> impl Iterator<Item = (Port, Choice)> + '_ {
        (self.0.get(owner).into_iter().flatten()).map(|(port, choice)| (*port, *choice))
    }

    /// Every choice, by owner and then by port.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Port, Choice)> {
        (self.0.iter()).flat_map(|(owner, ports)| {
            (ports.iter()).map(move |(port, choice)| (owner.as_str(), *port, *choice))
        })
    }
}

/// A program of the guest that listens, as the subsystem names it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    /// Whether it takes datagrams, by UDP; connections by TCP otherwise.
    pub udp: bool,
    /// Whose it is; empty when that cannot be told, so that the user cannot open it.
    pub owner: String,
    /// The name to show; empty for none.
    pub name: String,
    /// Whether localhost is among the addresses it listens at.
    pub at_localhost: bool,
    /// Whether it was to be open and the host's port is another's.
    pub taken: bool,
}

/// The list the settings show: each port of `listening` once for each owner, however many
/// addresses it listens at, and each one with a choice whose server is off now, by the name
/// `name_of` gives its owner. By name and then by port; those without a name come last.
pub fn rows(
    listening: impl IntoIterator<Item = Listener>,
    choices: &Choices,
    open_by_default: bool,
    name_of: impl Fn(&str) -> String,
) -> Vec<GuestPort> {
    let mut rows: BTreeMap<(String, Port), GuestPort> = BTreeMap::new();
    let row = |owner: &str, port: Port, name: String| {
        let choice = (choices.get(owner, port)).unwrap_or(Choice::default_of(open_by_default));
        GuestPort {
            port: port.number.into(),
            udp: port.udp,
            owner: owner.into(),
            name,
            listening: false,
            open: choice.open,
            host_port: choice.at_host(port.number).into(),
            taken: false,
            changeable: false,
            // For the subsystem to say, which knows whose the names are.
            shared: false,
        }
    };
    for one in listening {
        let port = Port {
            number: one.port,
            udp: one.udp,
        };
        let shown = (rows.entry((one.owner.clone(), port)))
            .or_insert_with(|| row(&one.owner, port, one.name));
        shown.listening = true;
        shown.changeable |= one.at_localhost && !one.owner.is_empty();
        shown.taken |= one.taken;
    }
    for (owner, port, _) in choices.iter() {
        let shown =
            (rows.entry((owner.into(), port))).or_insert_with(|| row(owner, port, name_of(owner)));
        // What was changed can be changed back, wherever its server listens now.
        shown.changeable = true;
    }
    let mut rows: Vec<GuestPort> = rows.into_values().collect();
    for shown in &mut rows {
        shown.open &= shown.changeable;
        shown.taken &= shown.open;
    }
    rows.sort_by_cached_key(|it| (it.name.is_empty(), it.name.to_lowercase(), it.port, it.udp));
    rows
}

/// Whose ports a part of the rule is for, as the kernel tells them apart.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Whose {
    /// The programs of this user.
    User(u32),
    /// The programs in this control group, whatever their user.
    Group(String),
}

/// The rule the kernel's process follows: what was chosen for each port, the first where there are
/// two for one, and `open_by_default` for the others.
pub fn rule<P: Into<Port>>(
    chosen: impl IntoIterator<Item = (Whose, P, Choice)>,
    open_by_default: bool,
) -> LocalhostPorts {
    let mut ports: BTreeMap<(Whose, Port), Choice> = BTreeMap::new();
    for (whose, port, choice) in chosen {
        ports.entry((whose, port.into())).or_insert(choice);
    }
    LocalhostPorts {
        open_by_default,
        ports: (ports.into_iter())
            .map(|((whose, port), choice)| {
                let (uid, group) = match whose {
                    Whose::User(uid) => (uid, String::new()),
                    Whose::Group(group) => (0, group),
                };
                LocalhostPort {
                    uid,
                    group,
                    port: port.number.into(),
                    open: choice.open,
                    host_port: choice.at_host(port.number).into(),
                    udp: port.udp,
                }
            })
            .collect(),
    }
}
