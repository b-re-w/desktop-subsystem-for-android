//! Linux's GPU render nodes (`/dev/dri/renderD*`), and the waiter on its shared objects.
//!
//! A render node is the part of a GPU's device that any program may use: it draws and computes,
//! and shows nothing. Its device requests and its shared objects are the host kernel's own.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

/// Where Linux keeps the GPU's nodes.
const DRI: &str = "/dev/dri";

/// The render nodes' minor numbers by their names.
fn minor_of(name: &str) -> Option<u32> {
    let number = name.strip_prefix("renderD")?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

pub(super) fn nodes() -> Vec<u32> {
    let mut found: Vec<u32> = std::fs::read_dir(DRI)
        .map(|folder| {
            folder
                .flatten()
                .filter_map(|entry| minor_of(&entry.file_name().to_string_lossy()))
                .collect()
        })
        .unwrap_or_default();
    found.sort_unstable();
    found
}

pub(super) fn open(minor: u32) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_CLOEXEC)
        .open(format!("{DRI}/renderD{minor}"))
}

pub(super) fn command(file: &File, command: u32, argument: &mut [u8]) -> io::Result<i64> {
    // The request's own size is in its number: the argument is as long.
    let size = ((command >> 16) & 0x3fff) as usize;
    if size > argument.len() {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    loop {
        // SAFETY: the argument has as many bytes as the request says it reads and writes.
        let result = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                command as libc::Ioctl,
                argument.as_mut_ptr(),
            )
        };
        if result >= 0 {
            return Ok(i64::from(result));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// A descriptor a request made in this process, which is now the caller's.
pub(super) fn adopt(fd: i32) -> Option<File> {
    // SAFETY: the host's kernel made the descriptor for this process just now, and nothing
    // else knows it.
    (fd >= 0).then(|| unsafe { File::from_raw_fd(fd) })
}

pub(super) fn raw(file: &File) -> i32 {
    file.as_raw_fd()
}

pub(super) fn seek(file: &File, offset: i64, whence: u32) -> io::Result<i64> {
    // SAFETY: plain values on an open descriptor.
    let at = unsafe { libc::lseek(file.as_raw_fd(), offset, whence as libc::c_int) };
    if at < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(at)
    }
}

pub(super) fn ready(file: &File, events: u32) -> u32 {
    let mut poll = libc::pollfd {
        fd: file.as_raw_fd(),
        events: events as libc::c_short,
        revents: 0,
    };
    // SAFETY: one pollfd of this frame's own; it does not wait.
    if unsafe { libc::poll(&mut poll, 1, 0) } <= 0 {
        return 0;
    }
    poll.revents as u32 & events
}

fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// The tag of the waiter's own wake-up.
const STOP: u64 = u64::MAX;

/// One thread that waits on every object a guest process waits on. Each watch says once.
pub(super) struct Waiter {
    epoll: Arc<OwnedFd>,
    wake: OwnedFd,
    /// The descriptors in the epoll.
    added: Mutex<HashSet<RawFd>>,
    thread: Option<JoinHandle<()>>,
}

impl Waiter {
    pub(super) fn new(fired: Box<dyn Fn(u64) + Send + Sync>) -> io::Result<Self> {
        // SAFETY: plain calls that make new descriptors of this process's own.
        let epoll = Arc::new(unsafe {
            OwnedFd::from_raw_fd(checked(libc::epoll_create1(libc::EPOLL_CLOEXEC))?)
        });
        // SAFETY: as above.
        let wake = unsafe {
            OwnedFd::from_raw_fd(checked(libc::eventfd(
                0,
                libc::EFD_CLOEXEC | libc::EFD_NONBLOCK,
            ))?)
        };
        let mut event = libc::epoll_event {
            events: libc::EPOLLIN as u32,
            u64: STOP,
        };
        // SAFETY: both descriptors are open; the event is this frame's own.
        checked(unsafe {
            libc::epoll_ctl(
                epoll.as_raw_fd(),
                libc::EPOLL_CTL_ADD,
                wake.as_raw_fd(),
                &mut event,
            )
        })?;
        let thread = std::thread::Builder::new()
            .name("gpu objects".into())
            .spawn({
                let epoll = Arc::clone(&epoll);
                move || wait(&epoll, &*fired)
            })?;
        Ok(Self {
            epoll,
            wake,
            added: Mutex::new(HashSet::new()),
            thread: Some(thread),
        })
    }

    /// Says once, with the object's number, when `file` is ready for one of `events`.
    pub(super) fn watch(&self, object: u64, file: &File, events: u32) -> io::Result<()> {
        let fd = file.as_raw_fd();
        let mut added = self.added.lock().unwrap_or_else(PoisonError::into_inner);
        let operation = if added.contains(&fd) {
            libc::EPOLL_CTL_MOD
        } else {
            libc::EPOLL_CTL_ADD
        };
        let mut event = libc::epoll_event {
            events: events | libc::EPOLLONESHOT as u32,
            u64: object,
        };
        // SAFETY: plain values and an event of this frame's own; the file is open.
        checked(unsafe { libc::epoll_ctl(self.epoll.as_raw_fd(), operation, fd, &mut event) })?;
        added.insert(fd);
        Ok(())
    }

    /// `file` closes: it is watched no more.
    pub(super) fn forget(&self, file: &File) {
        let fd = file.as_raw_fd();
        if self
            .added
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&fd)
        {
            // SAFETY: plain values; the file is still open.
            unsafe {
                libc::epoll_ctl(
                    self.epoll.as_raw_fd(),
                    libc::EPOLL_CTL_DEL,
                    fd,
                    std::ptr::null_mut(),
                )
            };
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        let one: u64 = 1;
        // SAFETY: eight bytes of this frame's own into the waiter's eventfd.
        unsafe { libc::write(self.wake.as_raw_fd(), std::ptr::from_ref(&one).cast(), 8) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn wait(epoll: &OwnedFd, fired: &(dyn Fn(u64) + Send + Sync)) {
    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 32];
    loop {
        // SAFETY: room for as many events as said, of this frame's own.
        let count = unsafe {
            libc::epoll_wait(
                epoll.as_raw_fd(),
                events.as_mut_ptr(),
                events.len() as libc::c_int,
                -1,
            )
        };
        if count < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        for event in &events[..count as usize] {
            let object = event.u64;
            if object == STOP {
                return;
            }
            fired(object);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_render_nodes_are_found_by_their_names() {
        assert_eq!(minor_of("renderD128"), Some(128));
        assert_eq!(minor_of("renderD"), None);
        assert_eq!(minor_of("card0"), None);
        assert_eq!(minor_of("renderD12x"), None);
    }

    #[test]
    fn fr49_a_request_longer_than_its_argument_is_refused() {
        let file = File::open("/dev/null").unwrap();
        // DRM_IOCTL_VERSION, 64 bytes.
        let mut short = [0u8; 8];
        let error = command(&file, 0xc040_6400, &mut short).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
    }
}
