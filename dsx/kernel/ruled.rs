//! What a rule says of the guest's servers at localhost ([`crate::localhost`]), carried out: the same
//! for those that listen for connections ([`crate::listens`]) and those that take datagrams
//! ([`crate::datagrams`]).
//!
//! Such a server has a socket of the host's for each address ([`crate::apart`]). Those at localhost come
//! and go with the rule alone, and the others with the host's networks.

use crate::apart::{locked, At, Need, Parts, Several, IN_USE};
use crate::listens::{AtLocalhost, Listening, Told};
use crate::localhost::{self, Applies, Localhost, Opens, Owner, Protocol, Rule};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// One of the host's sockets of such a server.
pub(crate) trait Part {
    fn is_over(&self) -> bool;

    fn end(self: &Arc<Self>);
}

/// What the rule said last, and what the host did.
#[derive(Default)]
pub(crate) struct Ruled {
    port: Option<u16>,
    refused: Vec<(SocketAddr, i32)>,
}

/// One socket of the guest's that a rule may say of.
pub(crate) trait Serves: Several {
    type Part: Part;

    const PROTOCOL: Protocol;

    /// Nobody waits for a process with that held.
    fn parts(&self) -> &Mutex<Parts<Arc<Self::Part>>>;

    /// What became of it at localhost, where a rule says which of its parts are there. Without one
    /// they are as those of a network.
    fn ruled(&self) -> Option<&Mutex<Ruled>>;

    /// Whose it is, while others can reach it and the kernel said.
    fn owner(&self) -> Option<Owner>;

    /// Has a socket of `opens` at `at`, with `alone` as [`Opens`] has it.
    fn come(&self, at: At, alone: bool, opens: &dyn Opens) -> Result<(), i32>;
}

/// Leaves of `wanted`, the addresses that `it` is to have sockets at, those of localhost out when a
/// rule says of them, but for those that are there by it.
pub(crate) fn leave_to_the_rule<T: Serves>(
    it: &T,
    parts: &Parts<Arc<T::Part>>,
    wanted: &mut Vec<At>,
) {
    if it.ruled().is_some() {
        wanted.retain(|it| !it.at.ip().is_loopback());
        let there = parts.iter().map(|it| it.0);
        wanted.extend(there.filter(|it| it.need == Need::Localhost));
    }
}

/// Where the host's programs reach `it` at localhost.
pub(crate) fn at_localhost<T: Serves>(it: &T) -> AtLocalhost {
    let Some(ruled) = it.ruled() else {
        return AtLocalhost::Not;
    };
    let (port, taken) = {
        let ruled = locked(ruled);
        let taken = ruled.refused.iter().any(|it| it.1 == IN_USE);
        (ruled.port, taken)
    };
    match port {
        Some(port) if taken => AtLocalhost::Taken(port),
        Some(port) if is_there(it) => AtLocalhost::At(port),
        _ => AtLocalhost::Not,
    }
}

/// Whether the host's programs reach it at an address of localhost.
fn is_there<T: Serves>(it: &T) -> bool {
    let parts = locked(it.parts());
    let mut there = parts.iter().filter(|it| it.0.need == Need::Localhost);
    there.any(|it| !it.1.is_over())
}

/// Whose it is and the port `rule` has it at, when it is one that others can reach and has a rule.
fn ruled_by<T: Serves>(it: &T, rule: &dyn Rule) -> Option<(Owner, Option<u16>)> {
    it.ruled()?;
    let owner = it.owner()?;
    let port = rule.port(&owner, T::PROTOCOL, it.asks().at);
    Some((owner, port.filter(|&port| port != 0)))
}

/// Nobody comes at localhost any more but to `port`.
fn leave<T: Serves>(it: &T, port: Option<u16>) {
    locked(it.parts()).keep(
        |at, part| {
            let stays = Some(at.at.port()) == port && !part.is_over();
            at.need != Need::Localhost || stays
        },
        |part| part.end(),
    );
    if let (Some(ruled), None) = (it.ruled(), port) {
        *locked(ruled) = Ruled::default();
    }
}

/// Has the host's programs come to `port` at localhost, unless it is `taken` by another of the
/// guest's.
fn come_to<T: Serves>(it: &T, port: u16, taken: bool, opens: &dyn Opens) {
    let here = it.asks().at;
    let alone = here.ip().to_canonical().is_loopback() || here.port() != port;
    let mut refused = Vec::new();
    for ip in it.asks().localhost() {
        let at = At {
            at: SocketAddr::new(*ip, port),
            need: Need::Localhost,
            network: 0,
        };
        if locked(it.parts()).has(&at) {
            continue;
        }
        let came = match taken {
            true => Err(IN_USE),
            false => it.come(at, alone, opens),
        };
        if let Err(error) = came {
            refused.push((at.at, error));
        }
    }
    let Some(ruled) = it.ruled() else {
        return;
    };
    let mut ruled = locked(ruled);
    for it in refused.iter().filter(|it| !ruled.refused.contains(it)) {
        localhost::say_refused(T::PROTOCOL, here.port(), it.0, it.1);
    }
    *ruled = Ruled {
        port: Some(port),
        refused,
    };
}

/// The rule for all of the guest's sockets of one protocol.
#[derive(Default)]
pub(crate) struct Ruler {
    localhost: OnceLock<Localhost>,
    /// Held while the rule is applied, so that the last one is what holds.
    applying: Mutex<()>,
}

impl Ruler {
    /// `localhost` says from here on, and `who` hears when it says otherwise.
    pub(crate) fn begin(&self, localhost: Localhost, who: Weak<dyn Applies>) {
        localhost.rules.follow(who);
        let _ = self.localhost.set(localhost);
    }

    /// Whether a rule says who reaches a server at `at` at localhost.
    pub(crate) fn is_ruled(&self, at: SocketAddr, ipv6_alone: bool) -> bool {
        let there = localhost::addresses(at.ip(), ipv6_alone);
        self.localhost.get().is_some() && at.port() != 0 && !there.is_empty()
    }

    /// Has each of `all` that others can reach be at localhost where the rule says now. Whether that
    /// changed anything. The first to have a port keeps it from those of others, and the oldest of
    /// those has it next.
    pub(crate) fn open<T: Serves>(&self, all: impl FnOnce() -> Vec<Arc<T>>) -> bool {
        let Some(localhost) = self.localhost.get() else {
            return false;
        };
        let _one = locked(&self.applying);
        let rule = localhost.rules.now();
        let all = all();
        let ruled: Vec<_> = (all.iter())
            .filter_map(|it| Some((it, ruled_by(&**it, &*rule)?)))
            .map(|(it, (owner, port))| (&**it, owner, port, at_localhost(&**it)))
            .collect();
        for (it, _, port, _) in &ruled {
            leave(*it, *port);
        }
        let mut has: Vec<_> = (ruled.iter())
            .filter(|it| is_there(it.0))
            .map(|it| (it.2, &it.1))
            .collect();
        for (it, owner, port, _) in &ruled {
            let Some(wanted) = *port else {
                continue;
            };
            let taken = has.iter().any(|had| had.0 == *port && had.1 != owner);
            come_to(*it, wanted, taken, &*localhost.opens);
            if is_there(*it) {
                has.push((*port, owner));
            }
        }
        ruled.iter().any(|it| at_localhost(it.0) != it.3)
    }
}

/// Tells where the guest's programs serve, of every protocol at once.
pub(crate) struct Says {
    told: Told,
    /// What was told last of connections and of datagrams. Held while it is told, so that whoever
    /// changed something last is heard last.
    last: Mutex<[Vec<Listening>; 2]>,
}

impl Says {
    pub(crate) fn new(told: Told) -> Self {
        Self {
            told,
            last: Mutex::default(),
        }
    }

    /// Those of `protocol` are where `now` says.
    pub(crate) fn say(&self, protocol: Protocol, now: impl FnOnce() -> Vec<Listening>) {
        let mut last = locked(&self.last);
        last[protocol as usize] = now();
        self.told.hears(last.concat());
    }
}
