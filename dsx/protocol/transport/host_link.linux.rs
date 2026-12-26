//! The guest's end of a connection to a program of the host, on a guest whose kernel is a
//! program of the host itself.
//!
//! That kernel has a device for each such program, `/dev/host-<name>`, which gives a connected
//! stream socket (`asm/hosted_link.h` of the hosted kernel). The device can be waited on: it
//! says when the host's program listens, so a guest's program that lost its connection sleeps
//! until the host's is back instead of trying on a timer.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::stream::{shut_down_both_ways, FramedConnection, StreamSocket};
use crate::Connection;

/// `HOSTED_LINK_CONNECT` of `asm/hosted_link.h`: `_IO('H', 0xd0)`.
const CONNECT: u32 = (b'H' as u32) << 8 | 0xd0;

/// The device of the host's program `name`.
pub fn device(name: &str) -> PathBuf {
    PathBuf::from(format!("/dev/host-{name}"))
}

fn open(path: &Path) -> io::Result<Option<File>> {
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(device) => Ok(Some(device)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn connect_through(device: &File) -> io::Result<OwnedFd> {
    loop {
        // SAFETY: the request takes no argument and returns a descriptor or an error.
        let fd = unsafe { libc::ioctl(device.as_raw_fd(), CONNECT as _) };
        if fd >= 0 {
            // SAFETY: the kernel just made the descriptor for this caller alone.
            return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// A connection to the host's program behind the device at `path`, or `None` when the kernel
/// has no such device.
pub fn link_at(path: &Path) -> io::Result<Option<OwnedFd>> {
    open(path)?
        .map(|device| connect_through(&device))
        .transpose()
}

/// A connection to the host's program `name`, or `None` when the kernel has no device for it.
pub fn link(name: &str) -> io::Result<Option<OwnedFd>> {
    link_at(&device(name))
}

/// [`link_at`], sleeping while the host's program does not listen. The kernel says when it
/// does; nothing is tried in between.
pub fn wait_and_link_at(path: &Path) -> io::Result<Option<OwnedFd>> {
    loop {
        // Opened again each time: a device whose program went away after the open stays hung up.
        let Some(device) = open(path)? else {
            return Ok(None);
        };
        match connect_through(&device) {
            Ok(link) => return Ok(Some(link)),
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {}
            Err(error) => return Err(error),
        }
        let mut wanted = libc::pollfd {
            fd: device.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one structure, which lives through the call.
        while unsafe { libc::poll(&mut wanted, 1, -1) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if wanted.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(io::Error::other("the device cannot be waited on"));
        }
    }
}

/// [`wait_and_link_at`] for the host's program `name`.
pub fn wait_and_link(name: &str) -> io::Result<Option<OwnedFd>> {
    wait_and_link_at(&device(name))
}

/// The stream socket of a connection to the host.
pub struct LinkSocket(UnixStream);

impl From<OwnedFd> for LinkSocket {
    fn from(link: OwnedFd) -> LinkSocket {
        LinkSocket(UnixStream::from(link))
    }
}

impl Read for LinkSocket {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for LinkSocket {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl StreamSocket for LinkSocket {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout)
    }

    fn shutdown(&mut self) {
        shut_down_both_ways(|how: Shutdown| self.0.shutdown(how));
    }

    fn try_clone(&self) -> io::Result<LinkSocket> {
        self.0.try_clone().map(LinkSocket)
    }
}

/// `link` as a connection that carries frames.
pub fn framed(link: OwnedFd) -> Box<dyn Connection> {
    Box::new(FramedConnection::new(LinkSocket::from(link)))
}

/// Frames over `link`, which stays connected when the connection returned is dropped: for the
/// first words on a link that another process carries on with.
pub fn borrowed(link: &OwnedFd) -> io::Result<Box<dyn Connection>> {
    let socket = LinkSocket::from(link.try_clone()?);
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

    #[test]
    fn x_fr7_a_kernel_without_the_device_has_no_link() {
        assert!(link_at(Path::new("/dev/host-of-nobody")).unwrap().is_none());
        assert!(wait_and_link_at(Path::new("/dev/host-of-nobody"))
            .unwrap()
            .is_none());
        // Something is there and gives no connection: that is an error, not a missing device.
        let error = link_at(Path::new("/dev/null")).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ENOTTY));
    }

    #[test]
    fn x_fr7_frames_go_both_ways_over_the_links_socket() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (mut guest, mut host) = (framed(ours.into()), framed(theirs.into()));
        guest.send(b"hello").unwrap();
        assert_eq!(host.recv(None).unwrap(), b"hello");
        host.close();
        assert_eq!(guest.recv(None), Err(crate::TransportError::Closed));
    }

    #[test]
    fn fr46_a_borrowed_socket_stays_connected_for_who_carries_on() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (ours, mut theirs) = (OwnedFd::from(ours), framed(theirs.into()));
        let mut first = borrowed(&ours).unwrap();
        first.send(b"first").unwrap();
        drop(first);
        framed(ours).send(b"second").unwrap();
        assert_eq!(theirs.recv(None).unwrap(), b"first");
        assert_eq!(theirs.recv(None).unwrap(), b"second");
        assert_eq!(theirs.recv(None), Err(crate::TransportError::Closed));
    }
}
