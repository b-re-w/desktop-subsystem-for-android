//! The echo requests of ICMP that a guest's programs send, as `ping` does, where Windows has to
//! send them.
//!
//! Windows sends an echo request for any program outside an app container, and refuses it to
//! a program inside one (`IcmpCreateFile` ends with "access is denied", also with the capabilities
//! for the network). So the process that started the container ([`Echoes`]), which
//! waits for its end anyway, sends the requests of the programs inside. A guest process opens a
//! pipe to it, which only the user and the programs of that one container may open, and hands the
//! pipe to the kernel's process ([`open`]). Nothing but echo requests and what came back for them
//! crosses it, and what one container may have the process keep for them is bounded.
//!
//! Nothing that Windows shows of the program is lost by that: a rule of its firewall for a program
//! does not stop the program's own echo requests, and its log names no program for them.

use crate::beside::{self, Kind, Place, Whose};
use crate::contain::Container;
use dsx_kernel::echoes::Serving;
use std::io::Result;

/// What the pipe is called.
const SERVICE: &str = "echoes";

/// Sends the echo requests of the programs of a container, for as long as it is kept.
pub struct Echoes {
    _serving: Serving,
}

impl Echoes {
    /// Begins for the programs of `container`. Two kernels of one user may run in one container:
    /// each serves the same pipe, and any of them sends for both.
    pub fn start(container: &Container) -> Result<Self> {
        let place = Place::of(container, SERVICE, Whose::Guests, Kind::Messages)?;
        Ok(Self {
            _serving: Serving::start(move || Ok(place.make()?.into_raw()))?,
        })
    }
}

/// A pipe for the kernel's process to hand echo requests of IPv6 or of IPv4 over
/// ([`dsx_kernel::echoes::asker`]), which the caller closes once that process has its own handle
/// of it. Outside a container this process sends them itself.
pub fn open(ipv6: bool) -> Result<usize> {
    match beside::container() {
        Some(container) => beside::open_messages(SERVICE, &container),
        None => dsx_kernel::echoes::serve(ipv6),
    }
}
