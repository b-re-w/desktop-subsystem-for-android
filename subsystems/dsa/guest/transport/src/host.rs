//! A connection to one of the host's programs, as the guest opens it.
//!
//! Where the guest's kernel is a program of the host, it has a device for each such program,
//! `/dev/host-<name>`, that gives a connected stream socket. In a VM there is no such device, and
//! the program listens on a vsock port.

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use dsa_transport::stream::{FramedConnection, StreamSocket};
use dsa_transport::{Connection, Connector, TransportError};

use crate::vsock::{VsockConnector, VsockSocket, VMADDR_CID_HOST};

/// `HOSTED_LINK_CONNECT` of the hosted kernel's `asm/hosted_link.h`: `_IO('H', 0xd0)`.
const CONNECT: u32 = (b'H' as u32) << 8 | 0xd0;

/// Connects to a program of the host.
pub struct HostConnector {
    /// What the guest calls the program.
    pub name: &'static str,
    /// The vsock address it has where there is no device for it. Another than
    /// [`VMADDR_CID_HOST`] is for a test, and is always used.
    pub cid: u32,
    pub port: u32,
}

/// The socket that the device at `path` gives, or `None` when there is no such device.
fn from_device(path: &Path) -> io::Result<Option<OwnedFd>> {
    let device = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(device) => device,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    loop {
        // SAFETY: the request takes no argument and returns a descriptor or an error.
        let fd = unsafe { libc::ioctl(device.as_raw_fd(), CONNECT as _) };
        if fd >= 0 {
            // SAFETY: the kernel just made the descriptor for this caller alone.
            return Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// A connection to the host's program `name`, or `None` where the kernel has no device for it.
pub fn link(name: &str) -> io::Result<Option<OwnedFd>> {
    from_device(&PathBuf::from(format!("/dev/host-{name}")))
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

/// A connected socket as a connection that carries frames, and closes with it.
pub fn framed(socket: OwnedFd) -> Box<dyn Connection> {
    Box::new(FramedConnection::new(VsockSocket::from(socket)))
}

/// Frames over `socket`, which stays connected when the connection returned is dropped: for the
/// first words on a socket that another process carries on with.
pub fn borrowed(socket: &OwnedFd) -> io::Result<Box<dyn Connection>> {
    let socket = VsockSocket::from(socket.try_clone()?);
    Ok(Box::new(FramedConnection::new(Borrowed(socket))))
}

/// A socket that its user does not shut down.
struct Borrowed(VsockSocket);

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

    #[test]
    fn pr1_vsock_is_used_only_where_the_kernel_has_no_device() {
        let none = from_device(Path::new("/dev/host-of-nobody")).unwrap();
        assert!(none.is_none());
        // Something is there and gives no connection: that is an error, not a VM.
        let error = from_device(Path::new("/dev/null")).unwrap_err();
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
