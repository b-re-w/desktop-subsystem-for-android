//! A connection to one of the host's programs, as the guest opens it.
//!
//! Where the guest's kernel is a program of the host, it has a device for each such program,
//! `/dev/host-<name>`, that gives a connected stream socket. In a VM there is no such device, and
//! the program listens on a vsock port.

use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::Duration;

use dsa_transport::host_link::LinkSocket;
pub use dsa_transport::host_link::{framed, link};
use dsa_transport::stream::{FramedConnection, StreamSocket};
use dsa_transport::{Connection, Connector, TransportError};

use crate::vsock::{VsockConnector, VMADDR_CID_HOST};

/// Connects to a program of the host.
pub struct HostConnector {
    /// What the guest calls the program.
    pub name: &'static str,
    /// The vsock address it has where there is no device for it. Another than
    /// [`VMADDR_CID_HOST`] is for a test, and is always used.
    pub cid: u32,
    pub port: u32,
}

/// Whether the guest's kernel is a program of the host: it has a device for the host's control
/// service then, which every guest reaches.
pub fn runs_this_kernel() -> bool {
    Path::new("/dev/host-control").exists()
}

impl HostConnector {
    /// The connected socket itself, for a connection that another process of the guest takes over.
    pub fn open(&self, timeout: Duration) -> Result<OwnedFd, TransportError> {
        if self.cid == VMADDR_CID_HOST {
            if let Some(fd) = link(self.name)? {
                return Ok(fd);
            }
        }
        let (cid, port) = (self.cid, self.port);
        VsockConnector { cid, port }.open(timeout)
    }
}

impl Connector for HostConnector {
    fn connect(&mut self, timeout: Duration) -> Result<Box<dyn Connection>, TransportError> {
        self.open(timeout).map(framed)
    }
}

/// Frames over `socket`, which stays connected when the connection returned is dropped: for the
/// first words on a socket that another process carries on with.
pub fn borrowed(socket: &OwnedFd) -> io::Result<Box<dyn Connection>> {
    let socket = LinkSocket::from(socket.try_clone()?);
    Ok(Box::new(FramedConnection::new(Borrowed(socket))))
}

/// A socket that its user does not shut down.
struct Borrowed(LinkSocket);

impl Read for Borrowed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for Borrowed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl StreamSocket for Borrowed {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout)
    }

    fn shutdown(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_transport::host_link::link_at;

    #[test]
    fn pr1_vsock_is_used_only_where_the_kernel_has_no_device() {
        let none = link_at(Path::new("/dev/host-of-nobody")).unwrap();
        assert!(none.is_none());
        // Something is there and gives no connection: that is an error, not a VM.
        let error = link_at(Path::new("/dev/null")).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ENOTTY));
    }

    #[test]
    fn fr46_a_borrowed_socket_stays_connected_for_who_carries_on() {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let (ours, mut theirs) = (OwnedFd::from(ours), framed(theirs.into()));
        let mut first = borrowed(&ours).unwrap();
        first.send(b"first").unwrap();
        drop(first);
        framed(ours).send(b"second").unwrap();
        assert_eq!(theirs.recv(None).unwrap(), b"first");
        assert_eq!(theirs.recv(None).unwrap(), b"second");
        assert_eq!(theirs.recv(None), Err(TransportError::Closed));
    }
}
