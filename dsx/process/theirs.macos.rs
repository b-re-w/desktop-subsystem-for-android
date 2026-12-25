//! Descriptors that a guest's host process hands to the kernel's process on macOS.
//!
//! Both have the same open file then, and for a socket macOS keeps whether calls wait in the
//! socket itself. So while the guest process has it too, it can turn waiting back on, or have the
//! last close wait (`SO_LINGER`), at any moment: code of the guest's that left its compartment
//! would hold the kernel's thread in `accept`, `connect` or `close`. macOS has no flag for one
//! call of `accept` or `connect` that keeps that call from waiting.
//!
//! So the kernel's process does nothing with such a socket before it is its own alone
//! ([`Theirs::alone`]). The host says so itself, and keeps it so: `F_SETCONFINED` is refused while
//! anybody else has the open file, in a process or on the way in a message, and from then on no
//! other process can be given it.

use std::io::{Error, Result};
use std::mem::ManuallyDrop;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

/// macOS's `fcntl` command that keeps an open file in this process (`<sys/fcntl.h>`). It wants a
/// descriptor that a fork does not copy.
const F_SETCONFINED: libc::c_int = 95;
/// The flag of a descriptor that a fork does not copy. `fcntl` takes it from nobody: it is given
/// with a guard of the descriptor, or as one is taken off.
const FD_CLOFORK: libc::c_int = 2;
/// The guard every guarded descriptor has: it is not duplicated.
const GUARD_DUP: libc::c_uint = 2;

extern "C" {
    /// Gives `fd` the guard `new`, or takes the guard `old` off when there is no new one. The
    /// descriptor's flags are `flags` once it has no guard.
    fn change_fdguard_np(
        fd: libc::c_int,
        old: *const u64,
        old_flags: libc::c_uint,
        new: *const u64,
        new_flags: libc::c_uint,
        flags: *mut libc::c_int,
    ) -> libc::c_int;
}

/// Held for reading from when a descriptor comes until no fork copies it, and for writing while a
/// process starts: the started one would have the descriptor too until it runs its program.
static STARTS: RwLock<()> = RwLock::new(());

/// No descriptor comes from a guest process while this is held.
pub(super) fn starting() -> RwLockWriteGuard<'static, ()> {
    STARTS.write().unwrap_or_else(|held| held.into_inner())
}

fn none_starts() -> RwLockReadGuard<'static, ()> {
    STARTS.read().unwrap_or_else(|held| held.into_inner())
}

/// A descriptor that a guest process handed over and may still have. Dropped, it is closed if it is
/// this process's alone, or no socket, whose close waits for nothing. So one that is still shared
/// is kept until the guest process ended ([`super::Watch::keep`]). One that somebody else has even
/// then stays open: its close could wait.
pub(super) struct Theirs(ManuallyDrop<OwnedFd>);

impl Theirs {
    /// The number that the next message over `socket` says, or `None` for one that says none, and what
    /// it carries. This waits for no message: `None` when there is none.
    pub(super) fn receive(socket: RawFd) -> Option<(Option<u32>, Vec<Self>)> {
        let _none = none_starts();
        let (got, bytes, carried) = super::receive_every::<4>(socket, true);
        if got <= 0 && carried.is_empty() {
            return None;
        }
        let said = (got == 4).then(|| u32::from_ne_bytes(bytes));
        let carried = carried.into_iter().map(|fd| {
            // One that cannot be kept from a fork is refused by `alone`.
            let _ = keep_from_forks(&fd);
            Self(ManuallyDrop::new(fd))
        });
        Some((said, carried.collect()))
    }

    /// The descriptor, once no other process has it nor can have it again, with nothing left on it
    /// that has a call of this process's wait. Itself while another has it.
    pub(super) fn alone(self) -> std::result::Result<OwnedFd, Self> {
        if self.confine().is_err() {
            return Err(self);
        }
        let mut this = ManuallyDrop::new(self);
        // SAFETY: taken once: `this` is not dropped, nor used again.
        Ok(unsafe { ManuallyDrop::take(&mut this.0) })
    }

    fn confine(&self) -> Result<()> {
        let fd = self.0.as_raw_fd();
        // SAFETY: an open descriptor of this value's.
        if unsafe { libc::fcntl(fd, F_SETCONFINED, 1) } != 0 {
            return Err(Error::last_os_error());
        }
        // Only now: whatever the process set on it before holds no longer.
        let not = libc::linger {
            l_onoff: 0,
            l_linger: 0,
        };
        // SAFETY: as above, with a value of the size said. What is no socket has no such option,
        // and closes at once.
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                std::ptr::from_ref(&not).cast(),
                size_of::<libc::linger>() as libc::socklen_t,
            )
        };
        // SAFETY: as above.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        // SAFETY: as above.
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } != 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Theirs {
    fn drop(&mut self) {
        if self.confine().is_ok() || !is_socket(&self.0) {
            // SAFETY: dropped once, here.
            unsafe { ManuallyDrop::drop(&mut self.0) };
        }
    }
}

fn is_socket(fd: &OwnedFd) -> bool {
    let mut kind: libc::c_int = 0;
    let mut length = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: an open descriptor, and room of the size given.
    unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            std::ptr::from_mut(&mut kind).cast(),
            &mut length,
        ) == 0
    }
}

/// Has no fork of this process copy `fd`, nor a program it starts have it.
fn keep_from_forks(fd: &OwnedFd) -> Result<()> {
    let guard: u64 = 1;
    let mut flags = libc::FD_CLOEXEC | FD_CLOFORK;
    // SAFETY: an open descriptor of the caller's, and words of this frame's. The guard goes on
    // and off again, which leaves the flags.
    unsafe {
        let fd = fd.as_raw_fd();
        let none = std::ptr::null();
        if change_fdguard_np(fd, none, 0, &guard, GUARD_DUP, std::ptr::null_mut()) != 0
            || change_fdguard_np(fd, &guard, GUARD_DUP, none, 0, &mut flags) != 0
        {
            return Err(Error::last_os_error());
        }
    }
    Ok(())
}

/// The kernel's end of a socket that a guest process may send descriptors over, also unasked. The
/// host closes those that nobody took when the socket goes, on the thread that closes it, and
/// that close could wait for as long as the process set. So they are taken first, each as
/// [`Theirs`], which this is to do once the process ended: the last that has it is dropped then.
pub(super) struct Line(OwnedFd);

impl Line {
    pub(super) fn new(socket: OwnedFd) -> Self {
        Self(socket)
    }
}

impl AsRawFd for Line {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        while Theirs::receive(self.as_raw_fd()).is_some() {}
    }
}
