//! A program in a container on the host's network that asks for its sockets there itself.
//!
//! The container's first process makes them, as [`super::sockets`] says. By default it hears of the calls
//! from the host's kernel, whose filter has a listener for them, and no thread below such a filter may have a
//! listener of its own. The kernel's process wants one for each guest thread ([`dsx_syscall::hand`]). So the
//! filter raises a signal for the call instead (`SECCOMP_RET_TRAP`), on the thread that makes it, and the
//! signal's handler here asks the first process over a socket and gives the call its result. The first process
//! makes the same sockets either way and no other, for whoever has that socket: the kernel's process, and the
//! process that asks names for a guest process, which is given it. Guest processes are not, so they may have no
//! socket made at all, where they could before: the call ends one that makes it. The sockets that the kernel wants
//! for one it asks for itself ([`make`]).

use super::sockets::{receive, say};
use std::io::{Error, Result};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};

/// The filter's word for the call: SIGSYS on the thread, and nothing is done.
pub(super) const RET_TRAP: u32 = 0x0003_0000;
/// The environment variable that says where the socket is that sockets are asked for over.
pub(super) const SOCKETS: &str = "DSX_CONTAINER_SOCKETS";
/// Where that is as the program begins: a number that nothing else has then.
pub(super) const PLACE: RawFd = 1000;

/// The socket, or -1.
static ASKS: AtomicI32 = AtomicI32::new(-1);

/// Asks for this program's sockets where its container has it do so ([`super::Container::asks_for_sockets`]).
/// Before the program makes any, and before it starts another.
pub(crate) fn begin() -> Result<()> {
    let place = std::env::var(SOCKETS).ok().and_then(|it| it.parse().ok());
    std::env::remove_var(SOCKETS);
    // SAFETY: plain values. A container that is on no network of the host's has nothing there.
    match place
        .filter(|&at: &RawFd| unsafe { libc::fcntl(at, libc::F_SETFD, libc::FD_CLOEXEC) } == 0)
    {
        Some(place) => over(place),
        None => Ok(()),
    }
}

/// Where this program asks, for one that it starts and that is to ask too.
pub(crate) fn place() -> Option<RawFd> {
    Some(ASKS.load(Ordering::Acquire)).filter(|&place| place >= 0)
}

/// This program asks over `place` from now on, which stays open.
pub(crate) fn over(place: RawFd) -> Result<()> {
    ASKS.store(place, Ordering::Release);
    // SAFETY: a whole action, whose handler uses only calls and what is on its own stack.
    let done = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        let handler: extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) = asked;
        action.sa_sigaction = handler as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGSYS, &action, std::ptr::null_mut())
    };
    match done {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

/// The thread made a call that the container's filter stopped, which it does for socket() alone. What the handler
/// leaves in the register for a result is what the call returns.
extern "C" fn asked(_: libc::c_int, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: the host's kernel gives the handler both, and takes the registers back from there. The error is the
    // thread's own, which the call that this is for sets by itself.
    unsafe {
        let error = *libc::__errno_location();
        // `siginfo_t`'s `_sigsys`: the call's number is behind the address after it.
        let number = info.cast::<u8>().add(24).cast::<i32>().read();
        let registers = &mut (*context.cast::<libc::ucontext_t>()).uc_mcontext;
        #[cfg(target_arch = "x86_64")]
        let words = [libc::REG_RDI, libc::REG_RSI, libc::REG_RDX]
            .map(|at| registers.gregs[at as usize] as i32);
        #[cfg(target_arch = "aarch64")]
        let words = [0, 1, 2].map(|at: usize| registers.regs[at] as i32);
        let result = match libc::c_long::from(number) == libc::SYS_socket {
            true => ask(words).unwrap_or_else(|error| -error),
            false => -libc::ENOSYS,
        };
        #[cfg(target_arch = "x86_64")]
        {
            registers.gregs[libc::REG_RAX as usize] = i64::from(result);
        }
        #[cfg(target_arch = "aarch64")]
        {
            registers.regs[0] = i64::from(result) as u64;
        }
        *libc::__errno_location() = error;
    }
}

/// A socket of this family, kind and protocol, asked for with no call that the filter stops. `None` where this
/// program does not ask for its sockets.
pub(crate) fn make(words: [i32; 3]) -> Option<Result<OwnedFd>> {
    place()?;
    Some(match ask(words) {
        // SAFETY: it came just now, and is nobody else's.
        Ok(made) => Ok(unsafe { OwnedFd::from_raw_fd(made) }),
        Err(error) => Err(Error::from_raw_os_error(error)),
    })
}

/// The socket of this family, kind and protocol, or the error's number.
fn ask(words: [i32; 3]) -> std::result::Result<i32, i32> {
    let mut ends = [-1; 2];
    let kind = libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC;
    // SAFETY: plain calls on this frame's own, and descriptors that it makes and closes.
    unsafe {
        if libc::socketpair(libc::AF_UNIX, kind, 0, ends.as_mut_ptr()) != 0 {
            return Err(*libc::__errno_location());
        }
        let sent = say(ASKS.load(Ordering::Acquire), &words, ends[1]);
        // The answer's end closes with the one that went, so that nobody waits for one that does not come.
        libc::close(ends[1]);
        let mut error = [0i32];
        let (length, made) = match sent {
            true => receive(ends[0], &mut error),
            false => (0, -1),
        };
        libc::close(ends[0]);
        match (length, made) {
            (0, _) => Err(libc::ENOSYS),
            (_, made) if made >= 0 => {
                if words[1] & libc::SOCK_CLOEXEC == 0 {
                    libc::fcntl(made, libc::F_SETFD, 0);
                }
                Ok(made)
            }
            _ if error[0] > 0 => Err(error[0]),
            // The host lets the user have no more descriptors.
            _ => Err(libc::EMFILE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contain::host::sockets::serve;
    use std::net::UdpSocket;
    use std::os::fd::FromRawFd;

    fn makes(family: i32, protocol: i32) -> Result<i32> {
        // SAFETY: plain values.
        match unsafe { libc::socket(family, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, protocol) } {
            made if made >= 0 => Ok(made),
            _ => Err(Error::last_os_error()),
        }
    }

    /// The whole way, with a thread in the place of the first process: a thread whose filter stops the call has
    /// the socket that the other one made, and none that it would not have been made before.
    #[test]
    fn fr28_a_program_that_asks_has_the_sockets_that_it_was_made_without_asking() {
        let mut ends = [-1; 2];
        let kind = libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC;
        // SAFETY: room for both.
        let made = unsafe { libc::socketpair(libc::AF_UNIX, kind, 0, ends.as_mut_ptr()) };
        assert_eq!(made, 0);
        let first = std::thread::spawn(move || {
            // SAFETY: the end is this thread's, and no program is looked for where sockets are asked for.
            unsafe { serve(ends[0], 0) }
        });
        let datagrams = libc::SOCK_DGRAM | libc::SOCK_CLOEXEC;
        assert!(make([libc::AF_INET, datagrams, 0]).is_none());
        over(ends[1]).unwrap();
        let made = make([libc::AF_INET, datagrams, 0]).unwrap().unwrap();
        UdpSocket::from(made).set_nonblocking(true).unwrap();
        let refused = make([libc::AF_INET, datagrams, libc::IPPROTO_SCTP]).unwrap();
        assert_eq!(
            refused.unwrap_err().raw_os_error(),
            Some(libc::EPROTONOSUPPORT)
        );
        std::thread::spawn(|| {
            let mut filter = crate::contain::host::allowlist_with(Some(RET_TRAP));
            // Whatever a test's thread does besides is let run.
            for step in &mut filter {
                if step.code == 0x06 && step.k != RET_TRAP {
                    step.k = 0x7fff_0000;
                }
            }
            let program = libc::sock_fprog {
                len: filter.len() as u16,
                filter: filter.as_mut_ptr(),
            };
            // SAFETY: the filter is this thread's alone, and lives for the call.
            unsafe {
                assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
                let mode = libc::SECCOMP_SET_MODE_FILTER;
                assert_eq!(libc::syscall(libc::SYS_seccomp, mode, 0, &program), 0);
            }
            let one = UdpSocket::bind("127.0.0.1:0").unwrap();
            let other = UdpSocket::bind("127.0.0.1:0").unwrap();
            one.send_to(b"asked", other.local_addr().unwrap()).unwrap();
            let mut came = [0; 8];
            assert_eq!(other.recv(&mut came).unwrap(), 5);
            // SAFETY: made just now.
            drop(unsafe {
                std::os::fd::OwnedFd::from_raw_fd(
                    makes(libc::AF_NETLINK, libc::NETLINK_ROUTE).unwrap(),
                )
            });
            let refused = |family, protocol| makes(family, protocol).unwrap_err().raw_os_error();
            assert_eq!(
                refused(libc::AF_NETLINK, libc::NETLINK_AUDIT),
                Some(libc::ENOSYS)
            );
            assert_eq!(
                refused(libc::AF_INET, libc::IPPROTO_SCTP),
                Some(libc::EPROTONOSUPPORT)
            );
        })
        .join()
        .unwrap();
        // SAFETY: the end is this test's, and nobody asks any more.
        unsafe { libc::close(ends[1]) };
        first.join().unwrap();
        ASKS.store(-1, Ordering::Release);
    }
}
