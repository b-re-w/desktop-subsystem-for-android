//! Where a program of the user's serves one device of the user's guest whose kernel is a program of
//! this host, when that program is not the one that started the kernel: the window manager, its
//! renderer, the device lender.
//!
//! The kernel's process opens a connection to a Unix socket for each connection of a guest's
//! program ([`crate::kernel_link`]). The socket is in a folder only the user reaches and may be
//! connected to by the user alone, and the kernel runs as that user. Which process the kernel is,
//! only the program that started it knows.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

/// The word to the kernel's process that a program listens at a place, which is kept while it
/// listens, so a connection of the guest that found the queue full waits for room.
pub(crate) struct Said {
    place: String,
    listening: Option<dsx_kernel::links::Listening>,
}

impl Said {
    /// Says that the program listens at `place`. A kernel that runs already hears that it listens
    /// again; one that starts later connects when it starts.
    pub(crate) fn listens(place: &Path) -> Said {
        let place = place.to_string_lossy().into_owned();
        let listening = dsx_kernel::links::listening_again(&place).ok();
        Said { place, listening }
    }

    /// Says that the program took a connection, so it has room. The kernel that connected listens
    /// for that word from the first connection after the program or the kernel started.
    pub(crate) fn took_one(&mut self) {
        let said = match &self.listening {
            Some(listening) => listening.has_room().is_ok(),
            None => false,
        };
        if !said {
            self.listening = dsx_kernel::links::listening_again(&self.place).ok();
        }
    }
}

/// A program's socket for one device of the guest. Dropping it removes the socket's file.
pub struct UserLink {
    listener: UnixListener,
    path: PathBuf,
    said: Said,
}

impl UserLink {
    /// Listens at `path`, which only this process's user may connect to. A socket left there by an
    /// earlier run is replaced.
    pub fn bind(path: &Path) -> Result<UserLink, String> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)
                .map_err(|e| format!("creating {}: {e}", folder.display()))?;
        }
        let _ = fs::remove_file(path);
        let listener = dsa_transport::socket_path::bind(path)
            .map_err(|e| format!("listening on {}: {e}", path.display()))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("protecting {}: {e}", path.display()))?;
        Ok(UserLink {
            listener,
            path: path.to_path_buf(),
            said: Said::listens(path),
        })
    }

    /// Hands each connection the guest makes to `serve`, until `stop` is set. The accept blocks
    /// until a guest connects, so nothing wakes between connections, and `stop` is seen when the
    /// next one comes. `accepting` is called each time the stop was looked at and the accept is
    /// about to wait. An error when the socket itself fails.
    pub fn take(
        &mut self,
        stop: &AtomicBool,
        mut accepting: impl FnMut(),
        mut serve: impl FnMut(UnixStream),
    ) -> io::Result<()> {
        while !stop.load(Ordering::Relaxed) {
            accepting();
            match self.listener.accept() {
                Ok((stream, _)) => {
                    self.said.took_one();
                    serve(stream);
                }
                Err(error) if is_one_guests_failure(error.kind()) => {}
                // The socket itself failed (no descriptors left, for one): trying it again at once
                // would spin and later would only be a timer, so the device is left unserved.
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Serves each connection the guest makes with `serve`, on a thread of its own named `name`,
    /// for as long as the process runs. `failed` hears why a connection, or every later one, was
    /// not served.
    pub fn serve(
        mut self,
        name: &'static str,
        serve: impl Fn(UnixStream) -> Result<(), String> + Clone + Send + 'static,
        failed: impl Fn(String) + Clone + Send + 'static,
    ) -> io::Result<()> {
        let thread = thread::Builder::new().name(format!("{name}s"));
        let taking = move || {
            let never = AtomicBool::new(false);
            let ended = self.take(
                &never,
                || {},
                |stream| {
                    let (serve, says) = (serve.clone(), failed.clone());
                    let started = thread::Builder::new().name(name.into()).spawn(move || {
                        if let Err(why) = serve(stream) {
                            says(why);
                        }
                    });
                    if let Err(why) = started {
                        failed(format!("a connection has no thread: {why}"));
                    }
                },
            );
            if let Err(why) = ended {
                failed(format!(
                    "connections are no longer taken on {}: {why}",
                    self.path.display()
                ));
            }
        };
        thread.spawn(taking).map(drop)
    }
}

impl Drop for UserLink {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Whether an accept failed for one guest's connection alone (it gave up before it was taken,
/// or a signal came), so the next one is waited for at once. Anything else is the socket
/// failing; `WouldBlock` among them, since the socket blocks and is never looked at on a timer.
fn is_one_guests_failure(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::sync::Arc;

    fn socket(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("dsa-link-{name}-{}.sock", std::process::id()))
    }

    #[test]
    fn nfr3_a_links_socket_blocks_in_its_accept_instead_of_looking_on_a_timer() {
        let link = UserLink::bind(&socket("blocks")).unwrap();
        // SAFETY: the listener's own descriptor, read for its flags only.
        let flags = unsafe { libc::fcntl(link.listener.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_NONBLOCK, 0, "the accept would not wait");
    }

    #[test]
    fn fr26_each_connection_is_served_as_it_comes_until_the_stop() {
        let path = socket("streams");
        let mut link = UserLink::bind(&path).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (served, streams) = std::sync::mpsc::channel();
        let (accepting, accepts) = std::sync::mpsc::channel();
        let taker = {
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                link.take(
                    &stop,
                    || {
                        let _ = accepting.send(());
                    },
                    |mut stream| {
                        let mut byte = [0u8; 1];
                        let _ = stream.read_exact(&mut byte);
                        let _ = served.send(byte[0]);
                    },
                )
            })
        };
        let wait = std::time::Duration::from_secs(5);
        for byte in [1u8, 2] {
            UnixStream::connect(&path)
                .unwrap()
                .write_all(&[byte])
                .unwrap();
            assert_eq!(streams.recv_timeout(wait), Ok(byte));
        }
        // The stop is seen when the accept returns: the next connection is served and the taking
        // ends. It is given once the taker has looked at the stop and gone into its accept
        // after the two; given sooner, the taker sees it before that accept, ends, and
        // the socket goes with it.
        for _ in 0..3 {
            assert_eq!(accepts.recv_timeout(wait), Ok(()));
        }
        stop.store(true, Ordering::Relaxed);
        UnixStream::connect(&path).unwrap().write_all(&[3]).unwrap();
        assert_eq!(streams.recv_timeout(wait), Ok(3));
        assert!(taker.join().unwrap().is_ok());
        // The taking ended at the stop, with no other accept, and the socket's file went.
        assert!(accepts.try_recv().is_err());
        assert!(!path.exists());
    }

    #[test]
    fn nfr3_a_failed_links_socket_is_left_not_tried_again_on_a_timer() {
        use std::io::ErrorKind;
        assert!(is_one_guests_failure(ErrorKind::ConnectionAborted));
        assert!(is_one_guests_failure(ErrorKind::Interrupted));
        // A blocking socket never answers WouldBlock; one that does is not retried.
        assert!(!is_one_guests_failure(ErrorKind::WouldBlock));
        assert!(!is_one_guests_failure(ErrorKind::Other));
    }
}
