//! What finding a way takes on Linux: the socket's descriptor, and who answers a proxy that asks
//! who the user is.

use std::net::TcpStream;
use std::os::fd::AsRawFd;

/// The number the kernel's process fetches `stream` by.
pub(crate) fn value(stream: &TcpStream) -> u64 {
    stream.as_raw_fd() as u64
}

/// Who answers a proxy that asks who the user is: nobody, so the program is told that it asked.
pub(crate) fn signer() -> Box<dyn dsx_proxy::sign::Signer> {
    Box::new(dsx_proxy::sign::Nobody)
}
