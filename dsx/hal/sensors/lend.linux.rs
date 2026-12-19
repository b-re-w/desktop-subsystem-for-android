//! An IIO buffer lent by the host's service over its Unix socket: the Linux sensors'
//! [`BufferLender`] for a program that may not set a buffer up itself.
//!
//! Setting an IIO device's buffer up writes files only root may write (its scan elements, its
//! trigger, `buffer/enable`), and its device node is root's alone. The host's service does that
//! and hands the open node over its socket (`SCM_RIGHTS`), with the frame that says it is open.
//! The connection then stays open as the lease: a new rate goes over it, and its end has the
//! service turn the buffer off.
//!
//! Each frame is a 4-byte little-endian length and the bytes, as the service's every
//! connection has them, and the handshake and the messages are the service's own protocol.

use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dsx_protocol::host_api::types::{
    envelope::Body, Envelope, OpenSensorBuffer, Role, SetSensorBufferRate,
};
use dsx_transport::stream::shut_down_both_ways;
use dsx_transport::{check_frame_len, Closer, Connection, TransportError};

use super::{BufferLease, BufferLender, LentBuffer};

/// How long the service has to answer.
const ANSWER_TIME: Duration = Duration::from_secs(5);

/// The host's service that lends IIO buffers at its socket, or none.
pub struct SocketLender {
    socket: Option<PathBuf>,
    build: String,
}

impl SocketLender {
    /// The service at `socket`; with `None` every buffer is refused, and the sensors read what
    /// they can without one. `build` names this program in the handshake.
    pub fn new(socket: Option<PathBuf>, build: String) -> SocketLender {
        SocketLender { socket, build }
    }
}

impl BufferLender for SocketLender {
    fn borrow(
        &self,
        device: &Path,
        channels: &[&str],
        interval: Duration,
    ) -> Result<LentBuffer, String> {
        let socket = self
            .socket
            .as_deref()
            .ok_or("no service lends IIO buffers to this program")?;
        let request = open_request(device, channels, interval)
            .ok_or_else(|| format!("{} is not an IIO device", device.display()))?;
        let stream = UnixStream::connect(socket)
            .map_err(|e| format!("cannot reach the service at {}: {e}", socket.display()))?;
        let mut connection = FdConnection::new(stream);
        let hello = dsx_protocol::host_api::local_hello(Role::Client, &self.build);
        dsx_protocol::host_api::client_connect(&mut connection, &hello, ANSWER_TIME)
            .map_err(|e| format!("the service did not take the connection: {e:?}"))?;
        dsx_protocol::host_api::send(&mut connection, request)
            .map_err(|e| format!("cannot ask the service: {e:?}"))?;
        let frame = connection
            .recv(Some(ANSWER_TIME))
            .map_err(|e| format!("the service did not answer: {e:?}"))?;
        match lend_answer(&frame) {
            LendAnswer::Opened => {
                let node = connection
                    .fds
                    .pop_front()
                    .ok_or("the service said the buffer is open but sent no device node")?;
                Ok(LentBuffer {
                    node,
                    lease: Box::new(SocketLease(connection)),
                })
            }
            LendAnswer::Refused(detail) => Err(detail),
            LendAnswer::Unexpected => Err("the service answered with something else".into()),
        }
    }
}

/// The connection a buffer was lent on: its end has the service turn the buffer off.
struct SocketLease(FdConnection);

impl BufferLease for SocketLease {
    fn set_rate(&mut self, interval: Duration) -> Result<(), String> {
        dsx_protocol::host_api::send(
            &mut self.0,
            Body::SetSensorBufferRate(SetSensorBufferRate {
                interval_us: interval_us(interval),
            }),
        )
        .map_err(|e| format!("cannot tell the service the new rate: {e:?}"))
    }
}

impl Drop for SocketLease {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// What the service said to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LendAnswer {
    Opened,
    Refused(String),
    Unexpected,
}

/// What a frame from the service says.
pub fn lend_answer(frame: &[u8]) -> LendAnswer {
    match dsx_protocol::host_api::decode(frame) {
        Ok(Envelope {
            body: Some(Body::SensorBufferOpened(_)),
        }) => LendAnswer::Opened,
        Ok(Envelope {
            body: Some(Body::SensorBufferRefused(refused)),
        }) => LendAnswer::Refused(refused.detail),
        _ => LendAnswer::Unexpected,
    }
}

/// The request for the device folder `device` and its scan elements `channels`.
pub fn open_request(device: &Path, channels: &[&str], interval: Duration) -> Option<Body> {
    let name = device.file_name()?.to_str()?.to_string();
    Some(Body::OpenSensorBuffer(OpenSensorBuffer {
        device: name,
        channels: channels.iter().map(|c| (*c).to_string()).collect(),
        interval_us: interval_us(interval),
    }))
}

/// An interval as the service takes it, at least a microsecond.
pub fn interval_us(interval: Duration) -> u32 {
    interval.as_micros().clamp(1, u128::from(u32::MAX)) as u32
}

/// Frames over the service's socket, keeping the descriptors that arrive with them, oldest
/// first.
struct FdConnection {
    stream: UnixStream,
    pending: Vec<u8>,
    fds: VecDeque<OwnedFd>,
}

impl FdConnection {
    fn new(stream: UnixStream) -> FdConnection {
        FdConnection {
            stream,
            pending: Vec::new(),
            fds: VecDeque::new(),
        }
    }

    /// A whole frame from what has arrived, if one is there.
    fn take_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        let Some(head) = self.pending.first_chunk::<4>() else {
            return Ok(None);
        };
        let len = u32::from_le_bytes(*head) as usize;
        check_frame_len(len)?;
        if self.pending.len() < 4 + len {
            return Ok(None);
        }
        let frame = self.pending[4..4 + len].to_vec();
        self.pending.drain(..4 + len);
        Ok(Some(frame))
    }

    /// Reads what has arrived, waiting at most `wait`, and keeps the descriptors that came with
    /// it. False when nothing came in time.
    fn read_some(&mut self, wait: Option<Duration>) -> Result<bool, TransportError> {
        let fd = self.stream.as_raw_fd();
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = wait.map_or(-1, |wait| wait.as_millis().min(i32::MAX as u128) as i32);
        // SAFETY: one valid pollfd.
        let ready = unsafe { libc::poll(&mut poll, 1, millis) };
        if ready == 0 {
            return Ok(false);
        }
        if ready < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(true)
            } else {
                Err(error.into())
            };
        }
        let mut buffer = [0u8; 4096];
        let mut iov = libc::iovec {
            iov_base: buffer.as_mut_ptr().cast(),
            iov_len: buffer.len(),
        };
        let mut control = [0u64; 16];
        // SAFETY: a zeroed msghdr is valid; its fields are set below.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1 as _;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control) as _;
        // SAFETY: a message whose buffers outlive the call; a descriptor that arrives is
        // close-on-exec at once.
        let read = unsafe { libc::recvmsg(fd, &mut message, libc::MSG_CMSG_CLOEXEC) };
        if read < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(true)
            } else {
                Err(error.into())
            };
        }
        // The descriptors first: they belong to the bytes that came with them.
        // SAFETY: walks the control messages the kernel wrote into `control`.
        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                if (*header).cmsg_level == libc::SOL_SOCKET
                    && (*header).cmsg_type == libc::SCM_RIGHTS
                {
                    let data = libc::CMSG_DATA(header).cast::<RawFd>();
                    let bytes = (*header).cmsg_len as usize - (data as usize - header as usize);
                    for index in 0..bytes / std::mem::size_of::<RawFd>() {
                        let raw = std::ptr::read_unaligned(data.add(index));
                        self.fds.push_back(OwnedFd::from_raw_fd(raw));
                    }
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        if read == 0 {
            return Err(TransportError::Closed);
        }
        self.pending.extend_from_slice(&buffer[..read as usize]);
        Ok(true)
    }
}

impl Connection for FdConnection {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        use std::io::Write;
        check_frame_len(frame.len())?;
        let mut data = Vec::with_capacity(4 + frame.len());
        data.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        data.extend_from_slice(frame);
        self.stream.write_all(&data).map_err(TransportError::from)
    }

    fn recv(&mut self, timeout: Option<Duration>) -> Result<Vec<u8>, TransportError> {
        let deadline = timeout.map(|timeout| Instant::now() + timeout);
        loop {
            if let Some(frame) = self.take_frame()? {
                return Ok(frame);
            }
            let wait = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            if !self.read_some(wait)? && wait.is_some() {
                return Err(TransportError::Timeout);
            }
        }
    }

    fn close(&mut self) {
        shut_down_both_ways(|how| self.stream.shutdown(how));
    }

    /// Shuts a second handle on the socket down, which wakes the `poll` a `recv` waits in.
    fn closer(&self) -> Result<Closer, TransportError> {
        let second = self.stream.try_clone()?;
        Ok(Closer::new(move || {
            shut_down_both_ways(|how| second.shutdown(how));
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    #[test]
    fn fr49_a_buffer_is_asked_for_by_its_device_folders_name() {
        let body = open_request(
            Path::new("/sys/bus/iio/devices/iio:device3"),
            &["in_angl0"],
            Duration::from_millis(100),
        )
        .unwrap();
        let Body::OpenSensorBuffer(request) = body else {
            panic!("not a request");
        };
        assert_eq!(request.device, "iio:device3");
        assert_eq!(request.channels, vec!["in_angl0".to_string()]);
        assert_eq!(request.interval_us, 100_000);
        assert_eq!(interval_us(Duration::ZERO), 1);
    }

    #[test]
    fn fr49_without_a_service_no_buffer_is_lent() {
        let lender = SocketLender::new(None, "test".into());
        assert!(lender
            .borrow(
                Path::new("/sys/bus/iio/devices/iio:device0"),
                &[],
                Duration::ZERO
            )
            .is_err());
    }

    #[test]
    fn fr49_the_node_comes_with_the_frame_that_says_the_buffer_is_open() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut connection = FdConnection::new(ours);
        let opened = dsx_protocol::host_api::encode(&Envelope {
            body: Some(Body::SensorBufferOpened(Default::default())),
        });
        let mut data = (opened.len() as u32).to_le_bytes().to_vec();
        data.extend_from_slice(&opened);
        let node = std::fs::File::open("/dev/null").unwrap();
        let raw = node.as_fd().as_raw_fd();
        let mut iov = libc::iovec {
            iov_base: data.as_mut_ptr().cast(),
            iov_len: data.len(),
        };
        let mut control = [0u64; 4];
        // SAFETY: a message whose buffers outlive the call, with room for one descriptor.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = &mut iov;
            message.msg_iovlen = 1 as _;
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(4) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(4) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<RawFd>(), raw);
            assert!(libc::sendmsg(theirs.as_raw_fd(), &message, 0) > 0);
        }
        let frame = connection.recv(Some(ANSWER_TIME)).unwrap();
        assert_eq!(lend_answer(&frame), LendAnswer::Opened);
        assert_eq!(connection.fds.len(), 1);
    }
}
