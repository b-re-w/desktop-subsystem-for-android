//! Another process on Linux, by its pidfd, and its memory, by `/proc/<pid>/mem` and
//! `process_vm_writev`.
//!
//! The kernel's process and every guest process are in one container
//! (`dsx/process/contain.linux.rs`): one user namespace, in which both are the same user with no
//! capability over the other; one PID namespace, whose `/proc` is the container's own; one
//! Landlock domain; one seccomp allowlist. The kernel's process started each guest process, so it
//! is that process's parent, and the host lets it reach the memory of its child:
//!
//! - The host checks a process that reads or writes another's memory as it would one that
//!   traces it ("attach" mode): the same user, no capability the other lacks, and the Yama rule
//!   of most distributions, which allows a process only its own descendants. A parent passes all
//!   three. Landlock lets a process reach those in its own domain, which a child is.
//! - Reading goes through `/proc/<pid>/mem`, opened once for reading. Landlock shows the
//!   container's `/proc` for reading, and the host lets such a read reach a page whatever the
//!   process's code may do with it (as a debugger reads), which a page the kernel took away to
//!   learn whether it is used needs: that page is there, but the guest's code may not touch it.
//! - Writing goes through `process_vm_writev`, which the container's allowlist names. Landlock
//!   lets nothing in the container write to `/proc`, so a write reaches only what the process's
//!   code may write itself.
//! - Descriptors come from the process with `pidfd_getfd`, which the allowlist names too.
//!
//! The process is named by its pid, which the host gives no other process while the kernel's
//! process, its parent, has not waited for it.

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::process::Child;
use std::sync::atomic::{AtomicI32, Ordering};

pub(crate) struct Peer {
    /// Whose memory is written.
    pid: AtomicI32,
    process: OwnedFd,
    memory: File,
}

impl Peer {
    pub(crate) fn of(child: &Child) -> Result<Self> {
        Self::numbered(child.id())
    }

    pub(crate) fn numbered(id: u32) -> Result<Self> {
        let pid = id as libc::pid_t;
        // SAFETY: plain values; the call makes a descriptor of the process.
        let process = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if process < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: the descriptor was made above and is this value's own.
        let process = unsafe { OwnedFd::from_raw_fd(process as libc::c_int) };
        Ok(Self {
            pid: AtomicI32::new(pid),
            process,
            memory: File::open(format!("/proc/{pid}/mem"))?,
        })
    }

    pub(crate) fn fetch(&self, handle: usize) -> Result<usize> {
        let handle = libc::c_int::try_from(handle).map_err(|_| ErrorKind::InvalidInput)?;
        // SAFETY: plain values; the call makes a descriptor of this process's own, or fails.
        let made =
            unsafe { libc::syscall(libc::SYS_pidfd_getfd, self.process.as_raw_fd(), handle, 0) };
        if made < 0 {
            return Err(Error::last_os_error());
        }
        Ok(made as usize)
    }

    pub(crate) fn read(&self, address: u64, into: &mut [u8]) -> Result<()> {
        self.memory
            .read_exact_at(into, address)
            .map_err(|error| match error.raw_os_error() {
                // The host says so of a page that is not there.
                Some(libc::EIO) => {
                    Error::new(ErrorKind::UnexpectedEof, "part of the memory was not there")
                }
                _ => error,
            })
    }

    pub(crate) fn goes_on_as(&self, pid: libc::pid_t) {
        self.pid.store(pid, Ordering::Release);
    }

    pub(crate) fn write(&self, address: u64, bytes: &[u8]) -> Result<()> {
        let pid = self.pid.load(Ordering::Acquire);
        let mut done = 0;
        while done < bytes.len() {
            let local = libc::iovec {
                iov_base: bytes[done..].as_ptr().cast_mut().cast(),
                iov_len: bytes.len() - done,
            };
            let remote = libc::iovec {
                iov_base: (address + done as u64) as *mut libc::c_void,
                iov_len: bytes.len() - done,
            };
            // SAFETY: the call reads `bytes` and writes only the peer's memory.
            let written = unsafe { libc::process_vm_writev(pid, &local, 1, &remote, 1, 0) };
            match written {
                written if written < 0 => return Err(Error::last_os_error()),
                0 => {
                    return Err(Error::new(
                        ErrorKind::UnexpectedEof,
                        "part of the memory was not there",
                    ))
                }
                written => done += written as usize,
            }
        }
        Ok(())
    }
}
