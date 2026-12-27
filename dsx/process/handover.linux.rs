//! A descriptor on its way between two processes: over a pair of connected Unix sockets that keep each
//! message whole.

use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};

/// A pair of connected Unix sockets that keep each message whole.
pub(crate) fn pair() -> Result<(OwnedFd, OwnedFd)> {
    pair_of(libc::SOCK_DGRAM)
}

/// As [`pair`], where one end also hears that the other is gone, after what it had sent.
pub(crate) fn pair_that_ends() -> Result<(OwnedFd, OwnedFd)> {
    pair_of(libc::SOCK_SEQPACKET)
}

fn pair_of(kind: libc::c_int) -> Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for the two descriptors.
    let made = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            kind | libc::SOCK_CLOEXEC,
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

/// The most files that a process is begun with, and the most bytes that say what it is.
const FILES_MOST: usize = 16;
const LINE_MOST: usize = 1024;

/// Leaves `line` and `files` in `socket` for a process that has its other end as its input, and that may
/// not have been started yet ([`begun`]).
pub(crate) fn begin(socket: &OwnedFd, line: &[u8], files: &[RawFd]) -> Result<()> {
    let len = size_of_val(files);
    // Room for one control message with all of them, aligned as the host's kernel reads it.
    let mut control = [0u64; 4 + FILES_MOST / 2];
    if line.len() > LINE_MOST || files.len() > FILES_MOST {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut io = libc::iovec {
        iov_base: line.as_ptr().cast_mut().cast(),
        iov_len: line.len(),
    };
    // SAFETY: a zeroed msghdr is valid; the fields set below point at this frame's own buffers, and the
    // control buffer has room for one header and as many descriptors as were counted.
    let sent = unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut io;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(len as u32) as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(len as u32) as _;
        let to = libc::CMSG_DATA(header);
        std::ptr::copy_nonoverlapping(files.as_ptr().cast::<u8>(), to, len);
        let flags = libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT;
        libc::sendmsg(socket.as_raw_fd(), &message, flags)
    };
    match sent {
        sent if sent < 0 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}

/// What [`begin`] left in `socket`: the line and the files, in their order, at the lowest free numbers.
/// Nothing when the other end is gone and had left none.
pub(crate) fn begun(socket: RawFd) -> Result<(Vec<u8>, Vec<OwnedFd>)> {
    let mut line = vec![0; LINE_MOST];
    let mut control = [0u64; 4 + FILES_MOST / 2];
    let mut io = libc::iovec {
        iov_base: line.as_mut_ptr().cast(),
        iov_len: line.len(),
    };
    let mut files = Vec::new();
    // SAFETY: as in `begin`. The host's kernel fills the control buffer and its length, and every
    // descriptor in it is this process's from then on and nobody's else.
    let read = unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut io;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = size_of_val(&control) as _;
        let read = libc::recvmsg(socket, &mut message, 0);
        if read < 0 {
            return Err(Error::last_os_error());
        }
        let header = libc::CMSG_FIRSTHDR(&message);
        if !header.is_null()
            && (*header).cmsg_level == libc::SOL_SOCKET
            && (*header).cmsg_type == libc::SCM_RIGHTS
        {
            // Its type is another one with another C library.
            #[allow(clippy::unnecessary_cast)]
            let len = (*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
            let from = libc::CMSG_DATA(header).cast::<RawFd>();
            for index in 0..len / size_of::<RawFd>() {
                files.push(OwnedFd::from_raw_fd(from.add(index).read_unaligned()));
            }
        }
        read as usize
    };
    line.truncate(read);
    Ok((line, files))
}

/// Has `files` be at the numbers from `first` on, in their order. They stay open for the life of the
/// process, and in a program it runs next.
///
/// # Safety
///
/// Nobody else has a descriptor at those numbers.
pub(crate) unsafe fn put_from(first: RawFd, files: Vec<OwnedFd>) -> Result<()> {
    let files: Vec<RawFd> = files.into_iter().map(IntoRawFd::into_raw_fd).collect();
    // So they are when the process has no other but the three that every one is started with.
    if files
        .iter()
        .zip(first..)
        .all(|(&file, number)| file == number)
    {
        return Ok(());
    }
    // Out of the way of the numbers they go to first.
    let mut high = Vec::new();
    for file in files {
        // SAFETY: plain values; the call makes a descriptor.
        let moved = unsafe { libc::fcntl(file, libc::F_DUPFD_CLOEXEC, 64) };
        if moved < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        high.push(unsafe { OwnedFd::from_raw_fd(moved) });
        // SAFETY: it came just now, and is this function's own.
        unsafe { libc::close(file) };
    }
    for (file, number) in high.iter().zip(first..) {
        // SAFETY: the caller's contract.
        if unsafe { libc::dup2(file.as_raw_fd(), number) } < 0 {
            return Err(Error::last_os_error());
        }
    }
    Ok(())
}

/// Has this process end when the one that started it does, whose end of `socket` was made there. Whether
/// that one is there still.
pub(crate) fn ends_with_maker(socket: RawFd) -> Result<bool> {
    // SAFETY: zero is a valid value of plain data.
    let mut maker: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = size_of_val(&maker) as libc::socklen_t;
    // SAFETY: plain values, and as many bytes of this frame's as are said.
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
            || libc::getsockopt(
                socket,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                std::ptr::from_mut(&mut maker).cast(),
                &mut len,
            ) != 0
        {
            return Err(Error::last_os_error());
        }
        // One that ended before this is no parent any more, and nothing is said of it.
        Ok(libc::getppid() == maker.pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Write};

    /// A process has its line and its files before it asks, also when what it was begun by let go of its
    /// own.
    #[test]
    fn nfr1_what_a_process_is_begun_with_waits_for_it() {
        let (ours, theirs) = pair_that_ends().unwrap();
        let mut made = Vec::new();
        let mut handed = Vec::new();
        for index in 0..12u8 {
            let mut ends = [0; 2];
            // SAFETY: room for the two descriptors, which this test owns from then on.
            let [read, mut write] = unsafe {
                assert_eq!(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC), 0);
                ends.map(|end| File::from_raw_fd(end))
            };
            write.write_all(&[index]).unwrap();
            handed.push(read.as_raw_fd());
            made.push(read);
        }
        begin(&ours, b"a line\n", &handed).unwrap();
        drop((made, ours));
        let (line, files) = begun(theirs.as_raw_fd()).unwrap();
        assert_eq!(line, b"a line\n");
        assert_eq!(files.len(), 12);
        for (index, file) in (0..).zip(files) {
            let mut byte = [0xff];
            File::from(file).read_exact(&mut byte).unwrap();
            assert_eq!(byte, [index]);
        }
        // The other end is gone, and says so.
        let (line, files) = begun(theirs.as_raw_fd()).unwrap();
        assert!(line.is_empty() && files.is_empty());
    }
}
