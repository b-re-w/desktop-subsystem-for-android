//! A socket of Windows that others connect to, which a guest process made.

use super::Place;
use crate::links::host::Busy;
use crate::links::sockets::{self, last, number_of};
use std::cell::UnsafeCell;
use std::net::SocketAddr;
use std::os::windows::io::OwnedSocket;
use std::sync::{Arc, Mutex, PoisonError};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::{
    listen, AcceptEx, IPPROTO_IPV6, IPV6_V6ONLY, SOCKADDR_STORAGE, SOCKET, SOCK_STREAM, SOL_SOCKET,
    SO_UPDATE_ACCEPT_CONTEXT,
};

/// The host writes both addresses of a connection here, each with 16 bytes more than it needs.
const ADDRESS: usize = size_of::<SOCKADDR_STORAGE>() + 16;

/// Room for what the host says of who came. Nobody reads it: the socket says the same.
struct Told(UnsafeCell<[u8; 2 * ADDRESS]>);

// SAFETY: only the host writes to it.
unsafe impl Send for Told {}
// SAFETY: as above.
unsafe impl Sync for Told {}

pub(super) struct Socket {
    busy: Busy,
    number: SOCKET,
    ipv6: bool,
    ipv6_alone: bool,
    told: Told,
    /// Keep other programs from the port while this has it ([`sockets::have_alone`]).
    taken: Mutex<Vec<OwnedSocket>>,
}

impl Socket {
    pub(super) fn new(
        socket: usize,
        at: SocketAddr,
        ipv6_alone: bool,
    ) -> Result<(Self, SocketAddr), i32> {
        sockets::ready();
        // SAFETY: the caller gives the socket away.
        let busy = unsafe { Busy::new(socket as HANDLE, sockets::close_socket) };
        let busy = busy.map_err(number_of)?;
        if at.is_ipv6() {
            sockets::set(socket, IPPROTO_IPV6, IPV6_V6ONLY, &u32::from(ipv6_alone));
        }
        let taken = sockets::have_alone(socket, at, SOCK_STREAM, ipv6_alone)?;
        let here = sockets::here(socket).ok_or_else(last)?;
        let this = Self {
            busy,
            number: socket,
            ipv6: at.is_ipv6(),
            ipv6_alone,
            told: Told(UnsafeCell::new([0; 2 * ADDRESS])),
            taken: Mutex::new(taken),
        };
        Ok((this, here))
    }

    pub(super) fn listen(&self, backlog: i32) -> Result<(), i32> {
        self.busy
            // SAFETY: the socket is open.
            .with(
                |socket| match unsafe { listen(socket as SOCKET, backlog) } {
                    0 => Ok(()),
                    _ => Err(last()),
                },
            )
            .unwrap_or(Err(super::GONE))
    }

    /// Has the host tell `place` when it gave `next` to somebody.
    pub(super) fn wait(&self, place: &Arc<Place>, next: &Next) -> Result<(), i32> {
        let mut length = 0;
        self.busy
            .start(place, came, |socket, under| {
                // SAFETY: the room is the place's, which what is under way keeps, and one such
                // thing is under way at a time.
                unsafe {
                    AcceptEx(
                        socket as SOCKET,
                        next.0,
                        self.told.0.get().cast(),
                        0,
                        ADDRESS as u32,
                        ADDRESS as u32,
                        &mut length,
                        under,
                    )
                }
            })
            .map_err(number_of)
    }

    /// The port is free from here on.
    pub(super) fn abandon(&self) {
        self.busy.abandon();
        (self.taken.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub(super) fn close(&self) {
        self.busy.close();
    }
}

fn came(place: &Arc<Place>, result: u32, _: usize) {
    let state = place.state();
    let known = result == 0
        && !state.over
        && (state.next.as_ref()).is_some_and(|next| {
            // Without it the host does not know the socket as one that is connected.
            sockets::set(
                next.0,
                SOL_SOCKET,
                SO_UPDATE_ACCEPT_CONTEXT,
                &place.socket.number,
            )
        });
    drop(state);
    place.came(known);
}

/// Windows has who comes take a socket that was made before ([`AcceptEx`]).
pub(super) const GIVEN: bool = true;

/// A socket for who comes next.
pub(super) struct Next(SOCKET);

impl Next {
    /// `None` without a socket, which Windows needs.
    pub(super) fn new(socket: Option<usize>, place: &Socket) -> Option<Self> {
        let socket = socket?;
        if place.ipv6 {
            let alone = u32::from(place.ipv6_alone);
            sockets::set(socket, IPPROTO_IPV6, IPV6_V6ONLY, &alone);
        }
        Some(Self(socket))
    }

    pub(super) fn give(self) -> Option<usize> {
        let socket = self.0;
        std::mem::forget(self);
        Some(socket)
    }
}

impl Drop for Next {
    fn drop(&mut self) {
        // SAFETY: the socket is this value's own.
        unsafe { sockets::close_socket(self.0 as HANDLE) };
    }
}
