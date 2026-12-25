//! The guest's TCP ports the host's programs reach at the host's localhost: what the user chose
//! for each, by whose port it is and its number, and the list the settings show.
//!
//! The subsystem says whether a port is open until the user says otherwise, who a port belongs to
//! (an Android app, a distribution), and where the choices are kept. The kernel's process opens
//! and closes the ports, by the rule made here ([`rule`]).

use std::collections::BTreeMap;

use dsx_protocol::host_api::types::{GuestPort, LocalhostPort, LocalhostPorts, SetGuestPort};
use serde::{Deserialize, Serialize};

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
pub fn asked(set: &SetGuestPort) -> Result<(u16, Choice), String> {
    let number = |it: u32| {
        u16::try_from(it).map_err(|_| format!("a TCP port is a number from 1 to 65535, not {it}"))
    };
    let port = number(set.port)?;
    if port == 0 {
        return Err("a TCP port is a number from 1 to 65535, not 0".into());
    }
    let host_port = number(set.host_port)?;
    Ok((
        port,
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
pub struct Choices(BTreeMap<String, BTreeMap<u16, Choice>>);

impl Choices {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, owner: &str, port: u16) -> Option<Choice> {
        self.0.get(owner)?.get(&port).copied()
    }

    /// Keeps `choice` for the port `port` of `owner`. One that is as the port is without it is
    /// forgotten instead.
    pub fn set(&mut self, owner: &str, port: u16, choice: Choice, open_by_default: bool) {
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
    pub fn of(&self, owner: &str) -> impl Iterator<Item = (u16, Choice)> + '_ {
        (self.0.get(owner).into_iter().flatten()).map(|(port, choice)| (*port, *choice))
    }

    /// Every choice, by owner and then by port.
    pub fn iter(&self) -> impl Iterator<Item = (&str, u16, Choice)> {
        (self.0.iter()).flat_map(|(owner, ports)| {
            (ports.iter()).map(move |(port, choice)| (owner.as_str(), *port, *choice))
        })
    }
}

/// A program of the guest that listens, as the subsystem names it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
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
    let mut rows: BTreeMap<(String, u16), GuestPort> = BTreeMap::new();
    let row = |owner: &str, port: u16, name: String| {
        let choice = (choices.get(owner, port)).unwrap_or(Choice::default_of(open_by_default));
        GuestPort {
            port: port.into(),
            owner: owner.into(),
            name,
            listening: false,
            open: choice.open,
            host_port: choice.at_host(port).into(),
            taken: false,
            changeable: false,
            // For the subsystem to say, which knows whose the names are.
            shared: false,
        }
    };
    for one in listening {
        let shown = (rows.entry((one.owner.clone(), one.port)))
            .or_insert_with(|| row(&one.owner, one.port, one.name));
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
    rows.sort_by_cached_key(|it| (it.name.is_empty(), it.name.to_lowercase(), it.port));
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
pub fn rule(
    chosen: impl IntoIterator<Item = (Whose, u16, Choice)>,
    open_by_default: bool,
) -> LocalhostPorts {
    let mut ports: BTreeMap<(Whose, u16), Choice> = BTreeMap::new();
    for (whose, port, choice) in chosen {
        ports.entry((whose, port)).or_insert(choice);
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
                    port: port.into(),
                    open: choice.open,
                    host_port: choice.at_host(port).into(),
                }
            })
            .collect(),
    }
}
