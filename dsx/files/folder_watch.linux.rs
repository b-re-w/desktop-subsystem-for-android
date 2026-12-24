//! Folders followed through inotify.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;

use super::Heard;

/// An eventfd that ends the wait.
pub(super) struct Stop(Arc<OwnedFd>);

impl Stop {
    pub(super) fn new() -> io::Result<Stop> {
        // SAFETY: plain flags; the result is checked.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        Ok(Stop(Arc::new(unsafe { OwnedFd::from_raw_fd(fd) })))
    }

    pub(super) fn stop(&self) {
        let one = 1u64;
        // SAFETY: an open eventfd, and eight bytes of this frame's.
        unsafe {
            libc::write(
                self.0.as_raw_fd(),
                std::ptr::from_ref(&one).cast(),
                std::mem::size_of_val(&one),
            )
        };
    }
}

pub(super) struct Waits {
    stop: Arc<OwnedFd>,
    inotify: Option<OwnedFd>,
}

/// A name made, moved in or out, or removed, and the folder's own end.
const NAMES: u32 = libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM | libc::IN_DELETE;
const SELF: u32 = libc::IN_DELETE_SELF | libc::IN_MOVE_SELF;

impl Waits {
    pub(super) fn new(stop: &Stop) -> io::Result<Waits> {
        Ok(Waits {
            stop: Arc::clone(&stop.0),
            inotify: None,
        })
    }

    /// Follows `folders`, and nothing it did before.
    pub(super) fn watch(&mut self, folders: &[PathBuf]) -> io::Result<()> {
        self.inotify = None;
        // SAFETY: plain flags; the result is checked.
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        let inotify = unsafe { OwnedFd::from_raw_fd(fd) };
        for folder in folders {
            let path = CString::new(folder.as_os_str().as_bytes())?;
            // SAFETY: an inotify descriptor and a path that ends in its zero byte.
            if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), NAMES | SELF) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        self.inotify = Some(inotify);
        Ok(())
    }

    pub(super) fn wait(&mut self) -> io::Result<Heard> {
        let inotify = self.inotify.as_ref().map_or(-1, |fd| fd.as_raw_fd());
        let entry = |fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut waits = [entry(self.stop.as_raw_fd()), entry(inotify)];
        // SAFETY: two entries of this frame's own; it sleeps until one is ready.
        while unsafe { libc::poll(waits.as_mut_ptr(), 2, -1) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if waits[0].revents != 0 {
            return Ok(Heard::Stop);
        }
        // All that is there: many names at once are one word.
        let mut heard = Heard::Change;
        let mut buffer = [0u64; 512];
        loop {
            let room = std::mem::size_of_val(&buffer);
            // SAFETY: the buffer is this frame's own and as long as `room`.
            let read = unsafe { libc::read(inotify, buffer.as_mut_ptr().cast(), room) };
            if read < 0 {
                let error = io::Error::last_os_error();
                return match error.kind() {
                    io::ErrorKind::WouldBlock => Ok(heard),
                    io::ErrorKind::Interrupted => continue,
                    _ => Err(error),
                };
            }
            // SAFETY: the bytes the call wrote, as bytes.
            let events =
                unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), read as usize) };
            if masks(events).any(|mask| mask & (SELF | libc::IN_IGNORED) != 0) {
                heard = Heard::Gone;
            }
        }
    }
}

/// What each event in a buffer of inotify's says happened.
fn masks(events: &[u8]) -> impl Iterator<Item = u32> + '_ {
    const HEADER: usize = std::mem::size_of::<libc::inotify_event>();
    let mut at = 0;
    std::iter::from_fn(move || {
        let header = events.get(at..at + HEADER)?;
        // wd, mask, cookie, then the name's length, each four bytes.
        let word = |from: usize| -> Option<u32> {
            Some(u32::from_ne_bytes(
                header.get(from..from + 4)?.try_into().ok()?,
            ))
        };
        at += HEADER + word(12)? as usize;
        word(4)
    })
}
