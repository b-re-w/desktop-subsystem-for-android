//! Who may connect to the servers of a guest, decided at the installation.
//!
//! A guest's program that listens for others listens with a socket of its own host process, so
//! the host's firewall knows it by that process' program. Where no rule covers the program, the
//! host may ask the user the first time it listens, and names the program rather than the
//! guest's. Setup decides instead: connections from private networks are allowed, and those from
//! public and domain networks are blocked.
//!
//! The rules are the user's from then on. They are made once: a [`Mark`] says so, and an update
//! or a repair that finds it changes nothing, so a rule the user changed stays changed and one
//! the user removed stays away. A removal takes every rule of the program, whatever its name is
//! by then.
#[cfg(windows)]
#[path = "firewall.mingw.rs"]
mod host;
#[cfg(windows)]
pub use host::*;

/// A kind of network that the computer is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Private,
    Public,
    Domain,
}

impl Network {
    /// Every kind gets a rule of its own, so that the user changes one without the others. None
    /// is left out: where a program has no rule for the network the computer is on, Windows asks.
    pub const ALL: [Network; 3] = [Network::Private, Network::Public, Network::Domain];

    /// Whether connections from such a network reach a guest's servers.
    pub fn is_allowed(self) -> bool {
        self == Network::Private
    }

    /// The kind in the names of rules.
    pub fn words(self) -> &'static str {
        match self {
            Network::Private => "private networks",
            Network::Public => "public networks",
            Network::Domain => "domain networks",
        }
    }
}

/// The rules of one program, as its subsystem names them.
pub struct Rules<'a> {
    pub program: &'a std::path::Path,
    /// The rule's name in the host's list of rules.
    pub name: &'a dyn Fn(Network) -> String,
    /// What the rules say of themselves. On Windows it may be the place of a text in a file
    /// (`@<file>,-<number>`), which each user is shown in their own language.
    pub description: &'a str,
}

/// Where a subsystem keeps that its rules were made.
pub trait Mark {
    fn is_set(&self) -> bool;
    fn set(&self) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

/// What making the rules once did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    /// The rules are there now.
    Rules,
    /// They were made before, and are the user's to change.
    Before,
    /// The program had rules already: the user answered the host's question before setup made
    /// rules. The answer stays.
    Answered,
}
