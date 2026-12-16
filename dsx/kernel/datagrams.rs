//! The datagrams a guest exchanges with other computers.
//!
//! A socket of the guest's for datagrams has one of the host's beside it from when it takes an
//! address for others to send to, or from the first time it reaches out. The two have the same
//! port. What comes is taken
//! by the guest's kernel itself, straight from the host, when it has been told that there is
//! something: nothing is kept here.

use crate::links::{Setting, Shared, BROKEN, ENDED, MADE, SPACE};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

#[cfg(windows)]
#[path = "datagrams.mingw.rs"]
mod host;
#[cfg(not(windows))]
mod host {
    //! No guest process runs on these hosts yet, so there is no socket of one.
    use super::{IpAddr, Place, Setting, SocketAddr};
    use std::sync::Arc;

    pub(super) enum Socket {}

    impl Socket {
        pub(super) fn new(
            _: usize,
            _: SocketAddr,
            _: super::Wanted,
        ) -> Result<(Self, SocketAddr), i32> {
            Err(super::UNREACHABLE)
        }
        pub(super) fn peer(&self, _: Option<SocketAddr>) -> Result<SocketAddr, i32> {
            match *self {}
        }
        pub(super) fn send(
            &self,
            _: &Arc<Place>,
            _: Option<SocketAddr>,
            _: &[u8],
        ) -> Result<bool, i32> {
            match *self {}
        }
        pub(super) fn receive(&self, _: &mut [u8]) -> Result<Option<(usize, SocketAddr)>, i32> {
            match *self {}
        }
        pub(super) fn watch(&self, _: &Arc<Place>) -> Result<(), i32> {
            match *self {}
        }
        pub(super) fn set(&self, _: Setting) {
            match *self {}
        }
        pub(super) fn group(&self, _: IpAddr, _: u32, _: bool) -> Result<(), i32> {
            match *self {}
        }
        pub(super) fn abandon(&self) {
            match *self {}
        }
        pub(super) fn close(&self) {
            match *self {}
        }
    }
}

/// How a socket for datagrams is to have its address.
#[derive(Clone, Copy, Default)]
pub struct Wanted {
    /// With that port, and no other when the host has given it away.
    pub exact: bool,
    /// Others may have the same one when they want it so too, as a program says of a port at
    /// which many listen.
    pub shared: bool,
    /// One for IPv6 is not for IPv4 as well.
    pub ipv6_alone: bool,
}

/// The kernel's error number for a network that cannot be reached (`ENETUNREACH`).
#[cfg_attr(windows, expect(dead_code, reason = "Windows says why itself"))]
const UNREACHABLE: i32 = 101;
/// The kernel's error number for what cannot be done without waiting (`EAGAIN`).
pub const AGAIN: i32 = 11;
/// The kernel's error number for a socket that is not there (`EBADF`).
const GONE: i32 = 9;

struct State {
    /// The host tells of the next datagram that comes.
    watching: bool,
    /// The host has yet to take the last datagram.
    sending: bool,
    here: SocketAddr,
    over: bool,
    closed: bool,
}

/// One socket.
struct Place {
    number: u64,
    links: Weak<Shared>,
    socket: host::Socket,
    state: Mutex<State>,
}

#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "only a host with sockets says how it went")
)]
impl Place {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Something came, or the host watches no more.
    fn stirred(&self) {
        let mut state = self.state();
        state.watching = false;
        self.settle(state);
    }

    /// The host took the datagram that it had no room for at first.
    fn went(&self) {
        let mut state = self.state();
        state.sending = false;
        self.settle(state);
    }

    fn settle(&self, mut state: MutexGuard<'_, State>) {
        if !state.over {
            drop(state);
            if let Some(links) = self.links.upgrade() {
                links.tell(self.number);
            }
        } else if !state.watching && !state.sending && !state.closed {
            state.closed = true;
            self.socket.close();
        }
    }

    fn end(&self) {
        let mut state = self.state();
        state.over = true;
        self.socket.abandon();
        self.settle(state);
    }
}

/// The sockets of one kernel.
#[derive(Default)]
pub(crate) struct Datagrams(Mutex<BTreeMap<u64, Arc<Place>>>);

impl Datagrams {
    fn places(&self) -> MutexGuard<'_, BTreeMap<u64, Arc<Place>>> {
        self.0.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn place(&self, number: u64) -> Option<Arc<Place>> {
        self.places().get(&number).cloned()
    }

    pub(crate) fn open(
        &self,
        links: &Arc<Shared>,
        socket: usize,
        at: SocketAddr,
        wanted: Wanted,
    ) -> Result<u64, i32> {
        let (socket, here) = host::Socket::new(socket, at, wanted)?;
        let place = Arc::new(Place {
            number: links.number(),
            links: Arc::downgrade(links),
            socket,
            state: Mutex::new(State {
                watching: false,
                sending: false,
                here,
                over: false,
                closed: false,
            }),
        });
        self.places().insert(place.number, place.clone());
        Ok(place.number)
    }

    pub(crate) fn peer(&self, number: u64, to: Option<SocketAddr>) -> Result<(), i32> {
        let place = self.place(number).ok_or(GONE)?;
        let here = place.socket.peer(to)?;
        place.state().here = here;
        Ok(())
    }

    pub(crate) fn send(
        &self,
        number: u64,
        to: Option<SocketAddr>,
        bytes: &[u8],
    ) -> Result<(), i32> {
        let place = self.place(number).ok_or(GONE)?;
        let mut state = place.state();
        if state.sending {
            return Err(AGAIN);
        }
        state.sending = !place.socket.send(&place, to, bytes)?;
        Ok(())
    }

    /// Takes the next datagram, and whose it is. [`AGAIN`] when none is there: the kernel is
    /// told of the next one then.
    pub(crate) fn receive(&self, number: u64, to: &mut [u8]) -> Result<(usize, SocketAddr), i32> {
        let place = self.place(number).ok_or(GONE)?;
        let mut state = place.state();
        if let Some(came) = place.socket.receive(to)? {
            return Ok(came);
        }
        if !state.watching && !state.over {
            place.socket.watch(&place)?;
            state.watching = true;
        }
        Err(AGAIN)
    }

    pub(crate) fn here(&self, number: u64) -> Option<SocketAddr> {
        Some(self.place(number)?.state().here)
    }

    pub(crate) fn state(&self, number: u64) -> u64 {
        match self.place(number) {
            None => ENDED | BROKEN,
            Some(place) if place.state().sending => MADE,
            Some(_) => MADE | SPACE,
        }
    }

    pub(crate) fn set(&self, number: u64, setting: Setting) {
        if let Some(place) = self.place(number) {
            place.socket.set(setting);
        }
    }

    pub(crate) fn group(
        &self,
        number: u64,
        group: IpAddr,
        network: u32,
        join: bool,
    ) -> Result<(), i32> {
        self.place(number)
            .ok_or(GONE)?
            .socket
            .group(group, network, join)
    }

    pub(crate) fn close(&self, number: u64) {
        let place = self.places().remove(&number);
        if let Some(place) = place {
            place.end();
        }
    }
}

impl Drop for Datagrams {
    fn drop(&mut self) {
        let places = std::mem::take(&mut *self.places());
        for place in places.into_values() {
            place.end();
        }
    }
}
