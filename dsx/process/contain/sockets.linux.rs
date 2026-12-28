//! The host's sockets of a container on the host's network.
//!
//! The container's programs are in a network namespace of their own, which holds their abstract
//! Unix sockets apart from the host's on every kernel (Linux ties those names to the network
//! namespace, not to files). The sockets of their connections are the host's all the same: a
//! call that makes an IPv4, IPv6 or routing socket stops in the host's kernel (a seccomp filter
//! that tells a listener, `SECCOMP_RET_USER_NOTIF`), and the container's first process, which
//! stayed in the host's network namespace, makes the socket there and puts it among the
//! caller's descriptors (`SECCOMP_IOCTL_NOTIF_ADDFD`), as the call's result. Only the making of a
//! socket goes this way: every connect, send and receive is the caller's own call on its own
//! descriptor, and no packet passes through another process.
//!
//! The socket is the user's, as one the caller made would be, and it is in the container's
//! control group, so the guard there ([`super::guard`]) sees each address it connects or sends
//! to. The process that makes it waits for the host's word that a call stopped, or that the
//! container ended: nothing is looked at on a timer.
//!
//! It runs in the container's first process ([`super::first`]), before that program's `main`,
//! and where the host did not run it again, in a copy of the starter made by `fork` while other
//! threads ran, so it uses only system calls and what is on its own stack.

/// The seccomp filter's word for a call it hands to the listener.
pub(super) const RET_USER_NOTIF: u32 = 0x7fc0_0000;
/// The filter's flag that makes a listener for it (`SECCOMP_FILTER_FLAG_NEW_LISTENER`).
pub(super) const NEW_LISTENER: libc::c_ulong = 1 << 3;

/// The listener's requests (`SECCOMP_IOCTL_NOTIF_*`): `_IOWR('!', 0, struct seccomp_notif)`,
/// `_IOWR('!', 1, struct seccomp_notif_resp)` and `_IOW('!', 3, struct seccomp_notif_addfd)`.
const RECEIVE: u32 = 0xc050_2100;
const ANSWER: u32 = 0xc018_2101;
const ADD_DESCRIPTOR: u32 = 0x4018_2103;
/// The descriptor added is the call's result, in one step (`SECCOMP_ADDFD_FLAG_SEND`, Linux
/// 5.14). Linux 5.13 adds it, and the answer follows.
const ADD_AND_ANSWER: u32 = 1 << 1;

/// The routing socket's protocols the container's programs may have: the host's networks, and
/// its devices' news.
const ROUTE: i32 = libc::NETLINK_ROUTE;
const DEVICES: i32 = libc::NETLINK_KOBJECT_UEVENT;

/// A call that stopped (`struct seccomp_notif`).
#[repr(C)]
struct Stopped {
    id: u64,
    pid: u32,
    flags: u32,
    number: i32,
    arch: u32,
    instruction_pointer: u64,
    arguments: [u64; 6],
}

/// Its answer (`struct seccomp_notif_resp`).
#[repr(C)]
struct Answer {
    id: u64,
    value: i64,
    error: i32,
    flags: u32,
}

/// A descriptor to put among the caller's (`struct seccomp_notif_addfd`).
#[repr(C)]
struct Added {
    id: u64,
    flags: u32,
    from: u32,
    at: u32,
    descriptor_flags: u32,
}

/// Whether a socket of `family` and `protocol` is one the container's programs may have of the
/// host's network. Of IPv4 and IPv6, those are TCP, UDP and ping, whose connections and
/// datagrams the guard sees ([`super::guard`]); no other protocol, as SCTP, whose datagrams to
/// an address it names the guard would not see.
pub(super) fn allowed(family: i32, protocol: i32) -> bool {
    match family {
        libc::AF_INET | libc::AF_INET6 => matches!(
            protocol,
            0 | libc::IPPROTO_TCP | libc::IPPROTO_UDP | libc::IPPROTO_ICMP | libc::IPPROTO_ICMPV6
        ),
        libc::AF_NETLINK => matches!(protocol, ROUTE | DEVICES),
        _ => false,
    }
}

/// Makes the sockets of the program `program` and of everything it starts, whose filter's
/// listener comes over `handoff`, until it ends.
///
/// # Safety
///
/// Called in the container's first process only, in the host's network namespace, as the user.
pub(super) unsafe fn serve(handoff: i32, program: libc::pid_t) {
    // SAFETY: the caller's contract; plain calls on this frame's own.
    unsafe {
        let mut first = [0i32; 3];
        let (length, came) = receive(handoff, &mut first);
        if length == std::mem::size_of_val(&first) {
            // The program asks for each socket itself.
            return serve_asked(handoff, first, came);
        }
        let listener = came;
        libc::close(handoff);
        if listener < 0 {
            // The program ended before it had its filter.
            return;
        }
        let ended = libc::syscall(libc::SYS_pidfd_open, program, 0) as i32;
        if ended < 0 {
            // With the listener gone, the program's calls that would stop fail instead.
            libc::close(listener);
            return;
        }
        let mut in_one_step = true;
        loop {
            let mut waits = [
                libc::pollfd {
                    fd: listener,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: ended,
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            if libc::poll(waits.as_mut_ptr(), 2, -1) < 0 {
                if *libc::__errno_location() == libc::EINTR {
                    continue;
                }
                break;
            }
            if waits[1].revents != 0 {
                break;
            }
            if waits[0].revents & libc::POLLIN != 0 {
                make(listener, &mut in_one_step);
            } else if waits[0].revents != 0 {
                // No program has the filter any more.
                break;
            }
        }
        libc::close(listener);
        libc::close(ended);
    }
}

/// Makes the sockets that the program asks for over `handoff` ([`super::asks`]), from the one it asked `first`,
/// whose answer goes over `answers`, until no process has the other end.
///
/// # Safety
///
/// As [`serve`].
unsafe fn serve_asked(handoff: i32, mut asked: [i32; 3], mut answers: i32) {
    // SAFETY: the caller's contract; plain calls on this frame's own.
    unsafe {
        loop {
            if answers >= 0 {
                let made = make_one(asked);
                let (fd, error) = made.map_or_else(|error| (-1, error), |fd| (fd, 0));
                say(answers, &[error], fd);
                if fd >= 0 {
                    libc::close(fd);
                }
                libc::close(answers);
            }
            let (length, came) = receive(handoff, &mut asked);
            if length == 0 {
                break;
            }
            answers = came;
            if length != std::mem::size_of_val(&asked) && answers >= 0 {
                libc::close(answers);
                answers = -1;
            }
        }
        libc::close(handoff);
    }
}

/// The socket of this family, kind and protocol, or the error's number.
fn make_one([family, kind, protocol]: [i32; 3]) -> Result<i32, i32> {
    if !allowed(family, protocol) {
        return Err(if matches!(family, libc::AF_INET | libc::AF_INET6) {
            libc::EPROTONOSUPPORT
        } else {
            libc::ENOSYS
        });
    }
    // SAFETY: plain values.
    let made = unsafe { libc::socket(family, kind, protocol) };
    if made < 0 {
        // SAFETY: the calling thread's own.
        return Err(unsafe { *libc::__errno_location() });
    }
    if family != libc::AF_NETLINK {
        // SAFETY: made just now, of that family.
        unsafe { quiet(made, family) };
    }
    Ok(made)
}

/// Answers one call that stopped.
///
/// # Safety
///
/// `listener` is a seccomp filter's listener.
unsafe fn make(listener: i32, in_one_step: &mut bool) {
    // SAFETY: the structures are this frame's own, as long as the requests say.
    unsafe {
        // The kernel wants the room it writes the call into zeroed.
        let mut stopped: Stopped = std::mem::zeroed();
        if libc::ioctl(listener, RECEIVE as _, std::ptr::from_mut(&mut stopped)) != 0 {
            // The caller is gone, or a signal came first.
            return;
        }
        let id = stopped.id;
        let [family, kind, protocol, ..] = stopped.arguments.map(|word| word as i32);
        if libc::c_long::from(stopped.number) != libc::SYS_socket {
            answer(listener, id, 0, libc::ENOSYS);
            return;
        }
        let made = match make_one([family, kind, protocol]) {
            Ok(made) => made,
            Err(why) => {
                answer(listener, id, 0, why);
                return;
            }
        };
        let mut added = Added {
            id,
            flags: if *in_one_step { ADD_AND_ANSWER } else { 0 },
            from: made as u32,
            at: 0,
            descriptor_flags: (kind & libc::SOCK_CLOEXEC) as u32,
        };
        let mut placed = libc::ioctl(listener, ADD_DESCRIPTOR as _, std::ptr::from_ref(&added));
        if placed < 0 && *in_one_step && *libc::__errno_location() == libc::EINVAL {
            // Linux 5.13: added first, answered after.
            *in_one_step = false;
            added.flags = 0;
            placed = libc::ioctl(listener, ADD_DESCRIPTOR as _, std::ptr::from_ref(&added));
        }
        if placed < 0 {
            let why = *libc::__errno_location();
            if why != libc::ENOENT {
                answer(listener, id, 0, why);
            }
        } else if !*in_one_step {
            answer(listener, id, i64::from(placed), 0);
        }
        libc::close(made);
    }
}

/// Keeps a multicast datagram the socket sends from being looped back to the host's own
/// sockets: what the host loops back is not let in to the container's either, so the copy
/// could reach only the host's programs. The filter refuses to turn it on again.
///
/// # Safety
///
/// `socket` is an IPv4 or IPv6 socket of this process's.
unsafe fn quiet(socket: i32, family: i32) {
    let off: libc::c_int = 0;
    let size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let value = std::ptr::from_ref(&off).cast();
    // SAFETY: the caller's contract; the value lives through the calls. A socket of a kind
    // without multicast says so, which changes nothing.
    unsafe {
        libc::setsockopt(
            socket,
            libc::IPPROTO_IP,
            libc::IP_MULTICAST_LOOP,
            value,
            size,
        );
        if family == libc::AF_INET6 {
            libc::setsockopt(
                socket,
                libc::IPPROTO_IPV6,
                libc::IPV6_MULTICAST_LOOP,
                value,
                size,
            );
        }
    }
}

/// Answers the call `id` with `value`, or with the error `errno` where it is not zero.
///
/// # Safety
///
/// `listener` is a seccomp filter's listener.
unsafe fn answer(listener: i32, id: u64, value: i64, errno: i32) {
    let answer = Answer {
        id,
        value,
        error: -errno,
        flags: 0,
    };
    // SAFETY: the caller's contract; the answer is this frame's own. A caller that is gone
    // takes no answer.
    unsafe { libc::ioctl(listener, ANSWER as _, std::ptr::from_ref(&answer)) };
}

/// Sends the descriptor `fd` over the socket `to`.
///
/// # Safety
///
/// Both are open. Only plain calls on this frame's own: it runs in a child of fork.
pub(super) unsafe fn send(to: i32, fd: i32) -> bool {
    // SAFETY: the caller's contract. A listener comes with one byte, which no question is as long as.
    unsafe { say(to, &[0u8], fd) }
}

/// Sends `words` over the socket `to`, with the descriptor `fd` where it is one.
///
/// # Safety
///
/// As [`send`].
pub(super) unsafe fn say<T: Copy>(to: i32, words: &[T], fd: i32) -> bool {
    let mut part = libc::iovec {
        iov_base: words.as_ptr().cast_mut().cast(),
        iov_len: std::mem::size_of_val(words),
    };
    let mut control = [0u64; 4];
    // SAFETY: the caller's contract; every pointer is to this frame's own.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        if fd >= 0 {
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<i32>(), fd);
        }
        loop {
            let sent = libc::sendmsg(to, &message, libc::MSG_NOSIGNAL);
            if sent >= 0 || *libc::__errno_location() != libc::EINTR {
                return sent == part.iov_len as isize;
            }
        }
    }
}

/// What comes over `from` next: how many bytes of `into` it is, none at the end, and the descriptor that came with
/// it, or -1. The descriptor closes as another program runs.
///
/// # Safety
///
/// `from` is open. Only plain calls on this frame's own: it runs in a child of fork.
pub(super) unsafe fn receive<T: Copy>(from: i32, into: &mut [T]) -> (usize, i32) {
    let mut part = libc::iovec {
        iov_base: into.as_mut_ptr().cast(),
        iov_len: std::mem::size_of_val(into),
    };
    let mut control = [0u64; 4];
    // SAFETY: the caller's contract; every pointer is to this frame's own.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control) as _;
        let length = loop {
            let got = libc::recvmsg(from, &mut message, libc::MSG_CMSG_CLOEXEC);
            if got < 0 && *libc::__errno_location() == libc::EINTR {
                continue;
            }
            if got <= 0 {
                return (0, -1);
            }
            break got as usize;
        };
        let header = libc::CMSG_FIRSTHDR(&message);
        if header.is_null()
            || (*header).cmsg_level != libc::SOL_SOCKET
            || (*header).cmsg_type != libc::SCM_RIGHTS
        {
            return (length, -1);
        }
        let came = std::ptr::read_unaligned(libc::CMSG_DATA(header).cast::<i32>());
        (length, came)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `_IOC(direction, '!', number, size)` as Linux encodes it on x86-64 and arm64 alike.
    fn request(direction: u32, number: u32, size: usize) -> u32 {
        (direction << 30) | ((size as u32) << 16) | (u32::from(b'!') << 8) | number
    }

    #[test]
    fn fr28_the_listeners_requests_are_those_of_the_hosts_kernel() {
        const READ_WRITE: u32 = 3;
        const WRITE: u32 = 1;
        assert_eq!(std::mem::size_of::<Stopped>(), 80);
        assert_eq!(std::mem::size_of::<Answer>(), 24);
        assert_eq!(std::mem::size_of::<Added>(), 24);
        assert_eq!(RECEIVE, request(READ_WRITE, 0, 80));
        assert_eq!(ANSWER, request(READ_WRITE, 1, 24));
        assert_eq!(ADD_DESCRIPTOR, request(WRITE, 3, 24));
    }

    #[test]
    fn fr28_only_network_and_routing_sockets_are_made_in_the_hosts_network() {
        for family in [libc::AF_INET, libc::AF_INET6] {
            assert!(allowed(family, 0));
            assert!(allowed(family, libc::IPPROTO_ICMP));
            assert!(allowed(family, libc::IPPROTO_TCP));
            assert!(allowed(family, libc::IPPROTO_UDP));
            // Protocols whose datagrams to an address they name the guard would not see.
            for protocol in [
                libc::IPPROTO_SCTP,
                libc::IPPROTO_MPTCP,
                libc::IPPROTO_UDPLITE,
            ] {
                assert!(!allowed(family, protocol), "{protocol}");
            }
        }
        assert!(allowed(libc::AF_NETLINK, libc::NETLINK_ROUTE));
        assert!(allowed(libc::AF_NETLINK, libc::NETLINK_KOBJECT_UEVENT));
        // Every socket of the host, its firewall, its audit log: not the guest's to see.
        for protocol in [
            libc::NETLINK_SOCK_DIAG,
            libc::NETLINK_AUDIT,
            libc::NETLINK_NETFILTER,
            libc::NETLINK_GENERIC,
        ] {
            assert!(!allowed(libc::AF_NETLINK, protocol), "{protocol}");
        }
        for family in [
            libc::AF_UNIX,
            libc::AF_PACKET,
            libc::AF_VSOCK,
            libc::AF_BLUETOOTH,
        ] {
            assert!(!allowed(family, 0), "{family}");
        }
    }
}
