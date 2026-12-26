//! Sockets at localhost on Linux and macOS: this process makes them, as each program of the host
//! that its user runs does.

use super::{Opens, Way};
use crate::apart::{Every, How};
use crate::links::sockets::{self, last, number_of};
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};

/// Has this process make them.
pub struct Own;

/// A socket that has the address `at`, with `alone` as [`Opens`] has it.
fn at_localhost(at: SocketAddr, alone: bool, how: How) -> Result<OwnedFd, i32> {
    let made = sockets::question(at.is_ipv6(), how).map_err(number_of)?;
    let socket = made.as_raw_fd();
    if at.is_ipv6() {
        let alone: libc::c_int = 1;
        sockets::set(socket, libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, &alone);
    }
    let nobody_has_all = sockets::own(socket, at, how)?;
    // Linux has refused it by now. macOS gives it beside such a program.
    if alone && !nobody_has_all && sockets::ENDING_KEEPS {
        let every = if at.is_ipv6() {
            Every::Ipv6
        } else {
            Every::Ipv4
        };
        let asks = sockets::question(at.is_ipv6(), how).map_err(number_of)?;
        sockets::nobody_has(asks.into_raw_fd() as usize, at.port(), every, how)?;
    }
    Ok(made)
}

impl Opens for Own {
    fn open(&self, at: SocketAddr, alone: bool) -> Result<usize, i32> {
        // Connections of who had the port before, which still end, keep nobody from it.
        let how = How {
            one_of_all: true,
            ..How::default()
        };
        let made = at_localhost(at, alone, how)?;
        // SAFETY: the socket is open.
        match unsafe { libc::listen(made.as_raw_fd(), libc::SOMAXCONN) } {
            0 => Ok(made.into_raw_fd() as usize),
            _ => Err(last()),
        }
    }

    fn open_datagrams(&self, at: SocketAddr, alone: bool, shared: bool) -> Result<Way, i32> {
        let how = How {
            datagrams: true,
            shared,
            one_of_all: true,
        };
        at_localhost(at, alone, how).map(|made| Way::Socket(made.into_raw_fd() as usize))
    }
}
