//! The volume of the Mac that holds the user's Android data, watched while Android runs.
//!
//! The kernel says of every volume when it runs low, has room again, or changed how much is free
//! (`EVFILT_FS`, which disk space warnings use too). The thread waits for that word and for its
//! stop, and wakes for nothing else; each time it asks for the volume's size and free space once.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

use dsa_host_core::host_volume::{volume_moved, HostVolume, VolumeChanged};

/// The user event that ends the wait.
const STOP: usize = 0;

fn event(filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    // SAFETY: zeroed is a valid kevent.
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    event.ident = STOP;
    event.filter = filter;
    event.flags = flags;
    event.fflags = fflags;
    event
}

fn change(queue: &OwnedFd, change: libc::kevent) -> io::Result<()> {
    let none = std::ptr::null_mut();
    // SAFETY: one change in, and room for no event.
    let done = unsafe { libc::kevent(queue.as_raw_fd(), &change, 1, none, 0, std::ptr::null()) };
    if done < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The size and free space of the volume that holds `folder`.
pub fn volume(folder: &Path) -> io::Result<HostVolume> {
    let path = CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: zeroed is a valid statfs.
    let mut about: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a path that ends in its zero byte, and room for the answer.
    if unsafe { libc::statfs(path.as_ptr(), &mut about) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(HostVolume {
        total_bytes: about.f_blocks * u64::from(about.f_bsize),
        free_bytes: about.f_bavail * u64::from(about.f_bsize),
    })
}

/// Calls what it was started with each time the volume changed by enough to matter to Android,
/// until it is dropped.
pub struct VolumeWatch {
    queue: Arc<OwnedFd>,
    thread: Option<JoinHandle<()>>,
}

impl VolumeWatch {
    pub fn start(folder: &Path, changed: VolumeChanged) -> io::Result<VolumeWatch> {
        // SAFETY: no arguments; the result is checked.
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        let queue = Arc::new(unsafe { OwnedFd::from_raw_fd(queue) });
        change(&queue, event(libc::EVFILT_USER, libc::EV_ADD, 0))?;
        change(
            &queue,
            event(libc::EVFILT_FS, libc::EV_ADD | libc::EV_CLEAR, 0),
        )?;
        let mut last = volume(folder)?;
        let folder = folder.to_path_buf();
        let waited = Arc::clone(&queue);
        let thread = std::thread::Builder::new()
            .name("dsa-volume-watch".into())
            .spawn(move || {
                while volumes_changed(&waited) {
                    let Ok(now) = volume(&folder) else {
                        continue;
                    };
                    if volume_moved(last, now) {
                        last = now;
                        changed();
                    }
                }
            })?;
        Ok(VolumeWatch {
            queue,
            thread: Some(thread),
        })
    }
}

/// Waits until the kernel says something of a volume. False once the watch is to end.
fn volumes_changed(queue: &OwnedFd) -> bool {
    // SAFETY: zeroed is a valid kevent.
    let mut heard: libc::kevent = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: no change, and room for one event.
        let count = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                std::ptr::null(),
                0,
                &mut heard,
                1,
                std::ptr::null(),
            )
        };
        if count > 0 {
            return heard.filter != libc::EVFILT_USER;
        }
        if count < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return false;
        }
    }
}

impl Drop for VolumeWatch {
    fn drop(&mut self) {
        let _ = change(&self.queue, event(libc::EVFILT_USER, 0, libc::NOTE_TRIGGER));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr9_the_watch_of_the_volume_begins_and_ends() {
        let folder = std::env::temp_dir();
        assert!(volume(&folder).unwrap().total_bytes > 0);
        let watch = VolumeWatch::start(&folder, Arc::new(|| {})).unwrap();
        // It waits without an end of its own: dropping it has to end it.
        drop(watch);
    }
}
