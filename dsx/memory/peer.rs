//! Another process of the same guest, as far as handing it what both share goes.
//!
//! The kernel's process starts every guest process and gives it its part of the guest: the
//! pool, and a channel for each of its threads. Nothing is inherited. A guest process holds
//! what it was given here and nothing else of the kernel's process.

#[cfg(windows)]
#[path = "peer.mingw.rs"]
mod host;

use std::io::Result;
use std::process::Child;

/// A process this one started.
pub struct Peer(host::Peer);

impl Peer {
    /// The process `child` is. The peer stays usable after `child` is waited for or dropped.
    pub fn of(child: &Child) -> Result<Self> {
        host::Peer::of(child).map(Self)
    }

    /// Gives the peer a handle of its own to what this process's `handle` names, with the
    /// same rights, and returns its value in the peer. This process keeps its own.
    pub fn give(&self, handle: usize) -> Result<usize> {
        self.0.give(handle)
    }

    /// Makes a handle of this process's own to what the peer's `handle` names, with the same
    /// rights, and returns it. The peer keeps its own. The value is the peer's word: it may name
    /// anything the peer has, or nothing.
    pub fn fetch(&self, handle: usize) -> Result<usize> {
        self.0.fetch(handle)
    }

    /// Closes the peer's own `handle`, which [`Peer::give`] returned and which nothing in the
    /// peer uses any more. A peer that has ended has none.
    pub fn take(&self, handle: usize) {
        self.0.take(handle)
    }
}
