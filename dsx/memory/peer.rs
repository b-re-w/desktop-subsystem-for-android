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

/// The peer's own memory, which the kernel's process reads and writes for the kernel when a page
/// that the peer alone uses is to be read or written, instead of moving the page into the pool.
impl Peer {
    /// Reserves `len` bytes of addresses in the peer and returns where they begin. They take no
    /// memory until they are committed, by the peer or by [`Peer::commit`].
    pub fn reserve(&self, len: u64) -> Result<u64> {
        let len = usize::try_from(len).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        self.0.reserve(len)
    }

    /// Has the peer's pages from `address` for `len` bytes, inside a reservation, be there. Those
    /// that were read as zeros; those that were keep what is in them.
    pub fn commit(&self, address: u64, len: u64) -> Result<()> {
        let len = usize::try_from(len).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        self.0.commit(address, len)
    }

    /// Reads the peer's bytes at `address` into `into`. Fails when any of them is not there.
    pub fn read(&self, address: u64, into: &mut [u8]) -> Result<()> {
        self.0.read(address, into)
    }

    /// Writes `bytes` to the peer's memory at `address`. Fails when any of it is not there.
    pub fn write(&self, address: u64, bytes: &[u8]) -> Result<()> {
        self.0.write(address, bytes)
    }
}
