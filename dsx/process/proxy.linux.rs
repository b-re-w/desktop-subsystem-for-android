//! What finding a way takes on Linux: the socket's descriptor, and who answers a proxy that asks
//! who the user is.

use std::net::TcpStream;
use std::os::fd::AsRawFd;

/// How a socket goes to the kernel's process, which takes it out of this one itself.
pub(crate) struct Hand;

impl Hand {
    /// The number the kernel's process fetches `stream` by.
    pub(crate) fn over(self, stream: &TcpStream) -> std::io::Result<u64> {
        Ok(crate::answers::handle(stream.as_raw_fd()))
    }
}

/// Nobody asked that `stream` be let go of: the kernel's process has its own already, or wants none.
/// Its own goes on or is closed without this one's doing.
pub(crate) fn let_go_unasked(_stream: &TcpStream) {}

/// Who answers a proxy that asks who the user is: nobody, so the program is told that it asked.
pub(crate) fn signer() -> Box<dyn dsx_proxy::sign::Signer> {
    Box::new(dsx_proxy::sign::Nobody)
}

/// Whether this process keeps the guest from `_to`: never, as programs in the host's kernel refuse
/// what goes to the host's own services.
pub(crate) fn refuses(_to: std::net::SocketAddr) -> bool {
    false
}
