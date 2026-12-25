//! Servers of the guest at the localhost of its host.
//!
//! A program of the guest may listen for the guest alone, at 127.0.0.1 or ::1, as the servers of
//! developers' tools do, or at every address. Which of them the host's programs reach at the host's
//! localhost, and at which port, one rule says ([`Rule`]). [`Rules::set`] puts another in its place
//! while programs listen, and they hear nothing of it.
//!
//! Without rules ([`crate::links::Links::with_localhost`]) all is as the host has it by itself. With
//! them every such listener has a socket of its own for each address ([`crate::apart`]), and those at
//! localhost come and go with the rule. A host whose own socket for every address is one for
//! localhost too (Linux, macOS) would open what the rule keeps shut. Nothing is open to the network
//! that the guest did not open.
//!
//! The guest is never refused anything for it. Where a program of the host has the port, that program
//! keeps it, and so does another listener of the guest's that had it first ([`AtLocalhost::Taken`]).
//! The latter tells when it lets go. No host says when a program of its own does, so that port is
//! asked for again at the next change of the rule and whenever a program of the guest listens.
//!
//! Who makes those sockets is the host's to say ([`Opens`]): a socket that listens cannot connect,
//! so having one gives the guest no way to the host's own servers. This is for connections alone. A
//! socket for datagrams that is made outside a container of Windows' and handed in is heard on as
//! well, but Windows also takes what is sent over it to a program of the host, even once it was shut
//! for sending, and the container is there to keep the guest from those.
//!
//! [`AtLocalhost::Taken`]: crate::listens::AtLocalhost::Taken

use crate::apart::{locked, IN_USE};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, Weak};

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "localhost.posix.rs"]
mod host;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use host::Own;

/// Whose a listener is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Owner {
    /// The guest's number for the user. Each app of Android's has its own.
    pub user: u32,
    /// The control group right below the guest's root that the program is in, which tells systems that
    /// share the guest's kernel apart. Empty for the root itself.
    pub group: String,
}

/// Says where the host's programs reach a listener of the guest's at localhost.
pub trait Rule: Send + Sync {
    /// The port of the host's for the listener of `owner` at `at`, which is where the guest has it, or
    /// `None` when it is the guest's alone. It is asked while others wait, so it is to know this
    /// without asking anybody.
    fn port(&self, owner: &Owner, at: SocketAddr) -> Option<u16>;
}

/// Every listener is at localhost, at the port it has.
pub struct Every;

impl Rule for Every {
    fn port(&self, _: &Owner, at: SocketAddr) -> Option<u16> {
        Some(at.port())
    }
}

/// None is.
pub struct Nothing;

impl Rule for Nothing {
    fn port(&self, _: &Owner, _: SocketAddr) -> Option<u16> {
        None
    }
}

/// Has the listeners there are be where the rule says now.
pub(crate) trait Applies: Send + Sync {
    fn apply(&self);
}

struct InForce {
    rule: Mutex<Arc<dyn Rule>>,
    applies: Mutex<Vec<Weak<dyn Applies>>>,
}

/// The rule in force, which the kernel and whoever changes it have together.
#[derive(Clone)]
pub struct Rules(Arc<InForce>);

impl fmt::Debug for Rules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Rules")
    }
}

impl Rules {
    pub fn new(rule: Arc<dyn Rule>) -> Self {
        Self(Arc::new(InForce {
            rule: Mutex::new(rule),
            applies: Mutex::default(),
        }))
    }

    /// Puts `rule` in its place. When this returns, no listener is at localhost that it does not
    /// open, and those that it opens are there, unless another has the port. Connections that the
    /// guest has stay. It is not to be called from what [`crate::listens::Told`] calls.
    pub fn set(&self, rule: Arc<dyn Rule>) {
        *locked(&self.0.rule) = rule;
        let applies: Vec<_> = {
            let mut applies = locked(&self.0.applies);
            applies.retain(|it| it.strong_count() > 0);
            applies.iter().filter_map(Weak::upgrade).collect()
        };
        for it in applies {
            it.apply();
        }
    }

    pub(crate) fn now(&self) -> Arc<dyn Rule> {
        locked(&self.0.rule).clone()
    }

    pub(crate) fn follow(&self, who: Weak<dyn Applies>) {
        locked(&self.0.applies).push(who);
    }
}

/// Makes the host's sockets at localhost. Each error is a number of the kernel's.
pub trait Opens: Send + Sync {
    /// A socket that listens at `at`, an address of localhost, and is this process's and the caller's
    /// to close. It does not wait for a guest process. With `alone` the guest has the port of `at` at
    /// no other address, and `at` is another's as well (`EADDRINUSE`) when that one has the port at
    /// every address.
    fn open(&self, at: SocketAddr, alone: bool) -> Result<usize, i32>;
}

/// Has the host's programs reach the guest's servers at localhost, as `rules` say, with sockets that
/// `opens` makes.
#[derive(Clone)]
pub struct Localhost {
    pub(crate) rules: Rules,
    pub(crate) opens: Arc<dyn Opens>,
}

impl fmt::Debug for Localhost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Localhost")
    }
}

impl Localhost {
    pub fn new(rules: Rules, opens: Arc<dyn Opens>) -> Self {
        Self { rules, opens }
    }
}

/// The addresses of localhost that a listener at `at` is for, one of each kind of address it takes:
/// none for one at an address of a network.
pub(crate) fn addresses(at: IpAddr, ipv6_alone: bool) -> &'static [IpAddr] {
    const IPV4: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
    const IPV6: IpAddr = IpAddr::V6(Ipv6Addr::LOCALHOST);
    match at.to_canonical() {
        ip if ip == IPV4 => &[IPV4],
        ip if ip == IPV6 => &[IPV6],
        IpAddr::V4(ip) if ip.is_unspecified() => &[IPV4],
        IpAddr::V6(ip) if ip.is_unspecified() && ipv6_alone => &[IPV6],
        IpAddr::V6(ip) if ip.is_unspecified() => &[IPV6, IPV4],
        _ => &[],
    }
}

/// Says, where this process says what went wrong, that the guest's server on `port` is not at `at`,
/// for the kernel's error number `error`.
pub(crate) fn say_refused(port: u16, at: SocketAddr, error: i32) {
    match error {
        IN_USE => eprintln!(
            "{at} on the host is another program's: the guest's server on port {port} is not \
             reached there"
        ),
        error => {
            eprintln!("the guest's server on port {port} is not reached at {at}: error {error}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr7_every_address_of_a_kind_is_one_at_localhost() {
        let of = |ip: &str, ipv6_alone| {
            let found = addresses(ip.parse().unwrap(), ipv6_alone);
            found.iter().map(IpAddr::to_string).collect::<Vec<_>>()
        };
        assert_eq!(of("0.0.0.0", false), ["127.0.0.1"]);
        assert_eq!(of("::", true), ["::1"]);
        assert_eq!(of("::", false), ["::1", "127.0.0.1"]);
        assert_eq!(of("127.0.0.1", false), ["127.0.0.1"]);
        assert_eq!(of("::ffff:127.0.0.1", false), ["127.0.0.1"]);
        assert_eq!(of("::1", false), ["::1"]);
        // The guest's own, as its server of names is, and one of a network.
        assert!(of("127.0.0.53", false).is_empty());
        assert!(of("192.0.2.1", false).is_empty());
    }

    #[test]
    fn x_fr7_the_rule_in_force_is_the_last_one_and_is_applied_at_once() {
        struct Counts(Mutex<u32>);
        impl Applies for Counts {
            fn apply(&self) {
                *locked(&self.0) += 1;
            }
        }
        let at = (Ipv4Addr::LOCALHOST, 3000).into();
        let rules = Rules::new(Arc::new(Nothing));
        let port = || rules.now().port(&Owner::default(), at);
        let counts = Arc::new(Counts(Mutex::default()));
        let who: Weak<Counts> = Arc::downgrade(&counts);
        rules.follow(who);
        assert_eq!(port(), None);
        rules.clone().set(Arc::new(Every));
        assert_eq!((port(), *locked(&counts.0)), (Some(3000), 1));
        drop(counts);
        rules.set(Arc::new(Nothing));
        assert_eq!(port(), None);
    }
}
