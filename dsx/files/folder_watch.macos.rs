//! Folders followed through a kqueue's vnode filter, which says when a folder's entries change.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;

use super::Heard;

/// The user event that ends the wait.
const STOP: usize = 0;

/// What ends the folder's own watch.
const GONE: u32 = libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_REVOKE;

fn event(ident: usize, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    // SAFETY: zeroed is a valid kevent.
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    event.ident = ident;
    event.filter = filter;
    event.flags = flags;
    event.fflags = fflags;
    event
}

fn change(queue: &OwnedFd, change: libc::kevent) -> io::Result<()> {
    // SAFETY: one change in, and room for no event.
    let done = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if done < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) struct Stop(Arc<OwnedFd>);

impl Stop {
    pub(super) fn new() -> io::Result<Stop> {
        // SAFETY: no arguments; the result is checked.
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        let queue = unsafe { OwnedFd::from_raw_fd(queue) };
        change(&queue, event(STOP, libc::EVFILT_USER, libc::EV_ADD, 0))?;
        Ok(Stop(Arc::new(queue)))
    }

    pub(super) fn stop(&self) {
        let _ = change(
            &self.0,
            event(STOP, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER),
        );
    }
}

pub(super) struct Waits {
    queue: Arc<OwnedFd>,
    /// Open for events only. Closing one ends its watch.
    folders: Vec<OwnedFd>,
}

impl Waits {
    pub(super) fn new(stop: &Stop) -> io::Result<Waits> {
        Ok(Waits {
            queue: Arc::clone(&stop.0),
            folders: Vec::new(),
        })
    }

    /// Follows `folders`, and nothing it did before.
    pub(super) fn watch(&mut self, folders: &[PathBuf]) -> io::Result<()> {
        self.folders.clear();
        for folder in folders {
            let path = CString::new(folder.as_os_str().as_bytes())?;
            // SAFETY: a path that ends in its zero byte, and plain flags.
            let fd = unsafe { libc::open(path.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: opened just now, and this function's own.
            let folder = unsafe { OwnedFd::from_raw_fd(fd) };
            change(
                &self.queue,
                event(
                    fd as usize,
                    libc::EVFILT_VNODE,
                    libc::EV_ADD | libc::EV_CLEAR,
                    libc::NOTE_WRITE | GONE,
                ),
            )?;
            self.folders.push(folder);
        }
        Ok(())
    }

    pub(super) fn wait(&mut self) -> io::Result<Heard> {
        loop {
            let mut heard = event(0, 0, 0, 0);
            // SAFETY: no change, and room for the one event of this frame's; it sleeps until
            // there is one.
            let got = unsafe {
                libc::kevent(
                    self.queue.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    &mut heard,
                    1,
                    std::ptr::null(),
                )
            };
            if got < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if heard.filter == libc::EVFILT_USER {
                return Ok(Heard::Stop);
            }
            return Ok(if heard.fflags & GONE != 0 {
                Heard::Gone
            } else {
                Heard::Change
            });
        }
    }
}
