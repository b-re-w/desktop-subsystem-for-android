//! A connection to one of the host's programs, as the guest opens it.
//!
//! Where the guest's kernel is a program of the host, it has a device for each such program,
//! `/dev/host-<name>`, that gives a connected stream socket. In a VM there is no such device, and
//! the program listens on a vsock port.

use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use dsa_transport::stream::FramedConnection;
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

impl Connector for HostConnector {
    fn connect(&mut self, timeout: Duration) -> Result<Box<dyn Connection>, TransportError> {
        if self.cid == VMADDR_CID_HOST {
            if let Some(fd) = link(self.name)? {
                return Ok(Box::new(FramedConnection::new(VsockSocket::from(fd))));
            }
        }
        let (cid, port) = (self.cid, self.port);
        VsockConnector { cid, port }.connect(timeout)
    }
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
}
