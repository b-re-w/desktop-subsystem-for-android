//! A descriptor on its way between two processes: over a pair of connected Unix sockets that keep each
//! message whole.

use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// A pair of connected Unix sockets that keep each message whole.
pub(crate) fn pair() -> Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for the two descriptors.
    let made = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            0,
            ends.as_mut_ptr(),
        )
    };
    if made != 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    Ok(unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) })
}

/// Sends `bytes`, and `fd` with them when there is one, over `socket`, whose other end is another
/// process's. When that has not taken what was sent before and there is no room, this does not wait
/// for it: [`std::io::ErrorKind::WouldBlock`].
pub(crate) fn send(socket: &OwnedFd, bytes: &[u8], fd: Option<RawFd>) -> Result<()> {
    let mut io = libc::iovec {
        iov_base: bytes.as_ptr().cast_mut().cast(),
        iov_len: bytes.len(),
    };
    // Room for one descriptor's control message, aligned as the host's kernel reads it.
    let mut control = [0u64; 4];
    // SAFETY: a zeroed msghdr is valid; the fields set below point at this frame's own buffers.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut io;
    message.msg_iovlen = 1;
    if let Some(fd) = fd {
        message.msg_control = control.as_mut_ptr().cast();
        // SAFETY: plain arithmetic of the host's C library.
        message.msg_controllen = unsafe { libc::CMSG_SPACE(4) } as usize;
        // SAFETY: the control buffer has room for one header and one descriptor.
        unsafe {
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(4) as usize;
            libc::CMSG_DATA(header).cast::<RawFd>().write_unaligned(fd);
        }
    }
    // SAFETY: the message's buffers live for the call.
    let sent = unsafe {
        libc::sendmsg(
            socket.as_raw_fd(),
            &message,
            libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT,
        )
    };
    if sent < 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// One message from `socket`: up to four bytes, and the descriptor it carried, as the lowest number
/// free from `from` on. `None` when no message waits and `now` says not to wait, or
/// when the socket is gone.
///
/// # Safety
///
/// `socket` is a socket of this process's.
pub(crate) unsafe fn receive(
    socket: RawFd,
    from: RawFd,
    now: bool,
) -> Option<([u8; 4], Option<OwnedFd>)> {
    let mut bytes = [0u8; 4];
    let mut io = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    let mut control = [0u64; 4];
    // SAFETY: a zeroed msghdr is valid; the fields set below point at this frame's own buffers.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut io;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = std::mem::size_of_val(&control);
    let flags = libc::MSG_CMSG_CLOEXEC | if now { libc::MSG_DONTWAIT } else { 0 };
    // SAFETY: the message's buffers live for the call.
    if unsafe { libc::recvmsg(socket, &mut message, flags) } <= 0 {
        return None;
    }
    // SAFETY: the host's kernel filled the control buffer and its length.
    let header = unsafe { libc::CMSG_FIRSTHDR(&message) };
    // SAFETY: `header` points into `control` when it is not null.
    let carried = !header.is_null()
        && unsafe {
            (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS
        };
    let file = carried.then(|| {
        // SAFETY: an SCM_RIGHTS message carries at least one descriptor, now this process's.
        let got = unsafe { libc::CMSG_DATA(header).cast::<RawFd>().read_unaligned() };
        // SAFETY: as above.
        let moved = unsafe { libc::fcntl(got, libc::F_DUPFD_CLOEXEC, from) };
        // SAFETY: as above.
        unsafe { libc::close(got) };
        // SAFETY: made just now, and the caller's.
        (moved >= 0).then(|| unsafe { OwnedFd::from_raw_fd(moved) })
    });
    Some((bytes, file.flatten()))
}
