//! Hears that the elevation helper listens on its socket.
//!
//! init makes the socket before it starts the helper, and nothing in the kernel tells that a
//! socket began to listen. So the helper says it itself: once it listens it touches the
//! socket's file ([`say_listening`]), and whoever waits for it watches the file's folder.

use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::time::Instant;

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the path contains NUL"))
}

/// Tells every [`HelperWatch`] on `socket` that somebody listens on it now. Called by the
/// listener, which owns the file, after it began to listen.
pub fn say_listening(socket: &Path) -> io::Result<()> {
    let path = c_path(socket)?;
    // SAFETY: a NUL-terminated path; no times means now.
    if unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), std::ptr::null(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What ended a [`HelperWatch::wait`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Woken {
    /// The helper began to listen since the last wait.
    Listening,
    /// [`HelperWatch::ring`] was called since the last wait.
    Rung,
    /// The time ran out.
    Late,
}

/// A watch on the helper's socket, and a bell the daemon rings when what it wants of the helper
/// changed. What comes while nobody waits is kept for the next wait, so a try to connect made
/// after the watch exists loses nothing.
pub struct HelperWatch {
    folder: OwnedFd,
    bell: OwnedFd,
    name: OsString,
}

impl HelperWatch {
    /// Watches for the socket at `socket`, which need not exist yet; its folder must.
    pub fn new(socket: &Path) -> io::Result<HelperWatch> {
        let (Some(folder), Some(name)) = (socket.parent(), socket.file_name()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the helper's socket has no folder to watch",
            ));
        };
        let folder = c_path(folder)?;
        // SAFETY: inotify_init1 takes flags and returns a new descriptor or -1.
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor was just made and is owned here alone.
        let watch = unsafe { OwnedFd::from_raw_fd(fd) };
        let mask = libc::IN_ATTRIB | libc::IN_ONLYDIR;
        // SAFETY: an inotify descriptor and a NUL-terminated path.
        if unsafe { libc::inotify_add_watch(watch.as_raw_fd(), folder.as_ptr(), mask) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: eventfd takes a count and flags and returns a new descriptor or -1.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(HelperWatch {
            folder: watch,
            // SAFETY: the descriptor was just made and is owned here alone.
            bell: unsafe { OwnedFd::from_raw_fd(fd) },
            name: name.to_os_string(),
        })
    }

    /// Ends the wait under way, or the next one.
    pub fn ring(&self) {
        let one = 1u64;
        // SAFETY: eight readable bytes. It fails only when the bell is rung already.
        unsafe {
            libc::write(
                self.bell.as_raw_fd(),
                (&one as *const u64).cast(),
                std::mem::size_of::<u64>(),
            )
        };
    }

    /// Waits until the helper listens or the bell rings, or until `until`. Without `until` it
    /// sleeps for as long as neither happens.
    pub fn wait(&self, until: Option<Instant>) -> io::Result<Woken> {
        loop {
            let timeout = match until {
                None => -1,
                Some(at) => {
                    let left = at.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Ok(Woken::Late);
                    }
                    left.as_millis().clamp(1, i32::MAX as u128) as i32
                }
            };
            let mut polls = [&self.folder, &self.bell].map(|fd| libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            // SAFETY: two pollfds that outlive the call.
            if unsafe { libc::poll(polls.as_mut_ptr(), 2, timeout) } < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if polls[0].revents != 0 && self.listening()? {
                return Ok(Woken::Listening);
            }
            if polls[1].revents != 0 {
                let mut count = 0u64;
                // SAFETY: eight writable bytes.
                unsafe {
                    libc::read(
                        self.bell.as_raw_fd(),
                        (&mut count as *mut u64).cast(),
                        std::mem::size_of::<u64>(),
                    )
                };
                return Ok(Woken::Rung);
            }
        }
    }

    /// Reads every event there is. True when one was of the helper's socket, or when so many
    /// came that the kernel dropped some.
    fn listening(&self) -> io::Result<bool> {
        let mut heard = false;
        // inotify_event is 4-byte aligned; a buffer of u32 keeps it so.
        let mut buffer = [0u32; 1024];
        let head = std::mem::size_of::<libc::inotify_event>();
        loop {
            // SAFETY: a buffer of its own size.
            let read = unsafe {
                libc::read(
                    self.folder.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    std::mem::size_of_val(&buffer),
                )
            };
            if read < 0 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::WouldBlock => return Ok(heard),
                    io::ErrorKind::Interrupted => continue,
                    _ => return Err(error),
                }
            }
            // SAFETY: the kernel wrote `read` bytes into the buffer.
            let bytes =
                unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), read as usize) };
            let mut at = 0;
            while at + head <= bytes.len() {
                // SAFETY: a whole event starts where the last one's name ended.
                let event = unsafe {
                    std::ptr::read_unaligned(bytes.as_ptr().add(at).cast::<libc::inotify_event>())
                };
                let name = &bytes[at + head..at + head + event.len as usize];
                let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
                if event.mask & libc::IN_IGNORED != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "the folder of the helper's socket is gone",
                    ));
                }
                heard |= event.mask & libc::IN_Q_OVERFLOW != 0
                    || OsString::from_vec(name.to_vec()) == self.name;
                at += head + event.len as usize;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn soon() -> Option<Instant> {
        Some(Instant::now() + Duration::from_millis(300))
    }

    fn folder(test: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("fr35-watch-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn nfr3_the_wait_for_the_helper_wakes_for_the_helper_alone() {
        let folder = folder("alone");
        let socket = folder.join("relay");
        let watch = HelperWatch::new(&socket).unwrap();
        // The socket's making is not the helper listening, nor is another socket's touch.
        std::fs::write(&socket, "").unwrap();
        std::fs::write(folder.join("other"), "").unwrap();
        say_listening(&folder.join("other")).unwrap();
        assert_eq!(watch.wait(soon()).unwrap(), Woken::Late);
        // Said before anybody waits, it is heard by the next wait, once.
        say_listening(&socket).unwrap();
        assert_eq!(watch.wait(None).unwrap(), Woken::Listening);
        assert_eq!(watch.wait(soon()).unwrap(), Woken::Late);
        // A socket made anew under the same name is heard too: the helper started again.
        std::fs::remove_file(&socket).unwrap();
        std::fs::write(&socket, "").unwrap();
        say_listening(&socket).unwrap();
        assert_eq!(watch.wait(None).unwrap(), Woken::Listening);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn nfr3_the_bell_ends_the_wait_for_the_helper() {
        let folder = folder("bell");
        let watch = HelperWatch::new(&folder.join("relay")).unwrap();
        watch.ring();
        watch.ring();
        assert_eq!(watch.wait(None).unwrap(), Woken::Rung);
        assert_eq!(watch.wait(soon()).unwrap(), Woken::Late);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn nfr3_a_watch_that_cannot_be_made_is_an_error() {
        let folder = folder("none").join("gone");
        assert!(HelperWatch::new(&folder.join("relay")).is_err());
    }
}
