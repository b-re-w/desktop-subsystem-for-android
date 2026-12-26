//! The folders a container is let into and out of while it runs.
//!
//! What a mount namespace holds is made as the container starts, and none of its programs may mount
//! anything later. So where folders are to come and go, the container has the folder they are all in
//! as a small file system of its own, with nothing in it but them. The host's folder is held beside
//! it, in a folder that nobody may enter: a process that joins the container's user namespace has the
//! privilege to, and a program inside has not. Such a process, which this program makes for that
//! alone, shows one folder from there in its place, or takes it away again.
//!
//! The programs inside see the small file system through a mount that is read only, so they make and
//! remove nothing in it themselves. A folder shown there has the rights of a Landlock rule that was
//! made for the small file system at the start.

use super::outside::{join, joined};
use super::{c_path, fd_path, User};
use std::cell::Cell;
use std::ffi::{CStr, CString};
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// Where the container holds what only this program reaches: the host's folder, and a mount of the
/// small file system that can be changed.
pub(super) const HELD: &str = "/.held-folders";
const HELD_HOST: &str = "/.held-folders/host";
const HELD_PLACES: &str = "/.held-folders/places";

/// The kernel's word for a mount that nobody runs a program from and that has no device.
const PLAIN: libc::c_ulong = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;

/// The folder a container's come and go below, and those of its programs that run.
#[derive(Default)]
pub(super) struct Later(Mutex<Known>);

#[derive(Default)]
struct Known {
    above: Option<PathBuf>,
    /// The first process of each container that was started with it.
    running: Vec<OwnedFd>,
}

impl Later {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(|held| held.into_inner())
    }

    pub(super) fn below(&self, above: PathBuf) -> Result<()> {
        if !above.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        self.known().above = Some(above);
        Ok(())
    }

    /// What building a container takes, whose root is at `root` meanwhile. `None` when nothing
    /// comes or goes.
    pub(super) fn plan(&self, root: &Path) -> Result<Option<Planned>> {
        let Some(above) = self.known().above.clone() else {
            return Ok(None);
        };
        let at = |path: &Path| c_path(&root.join(path.strip_prefix("/").unwrap_or(path)));
        Ok(Some(Planned {
            path: c_path(&above)?,
            above_at: at(&above)?,
            held_at: at(Path::new(HELD))?,
            host_at: at(Path::new(HELD_HOST))?,
            places_at: at(Path::new(HELD_PLACES))?,
            opened: Cell::new(-1),
            above,
        }))
    }

    /// The container whose first process is `process` holds the folder.
    pub(super) fn runs(&self, process: &OwnedFd) -> Result<()> {
        self.known().running.push(process.try_clone()?);
        Ok(())
    }

    /// Shows `folder` to the programs that run.
    pub(super) fn show(&self, folder: &Path, user: User) -> Result<()> {
        self.each(folder, user, true)
    }

    /// Takes `folder` away from them. One that is in use stays, and so does what is in it.
    pub(super) fn hide(&self, folder: &Path, user: User) -> Result<()> {
        self.each(folder, user, false)
    }

    fn each(&self, folder: &Path, user: User, there: bool) -> Result<()> {
        let mut known = self.known();
        // An ended one is not joined, and its number is not another's: the descriptor says so.
        known.running.retain(runs);
        let below = (known.above.as_ref()).and_then(|above| folder.strip_prefix(above).ok());
        let Some(below) = below.filter(|below| below.components().next().is_some()) else {
            // One of the start stays until the container ends.
            return if known.running.is_empty() || !there {
                Ok(())
            } else {
                Err(Error::new(
                    ErrorKind::Unsupported,
                    "a container that runs is let only into folders below the one it was started \
                     with for that",
                ))
            };
        };
        let below = below.to_path_buf();
        (known.running.iter()).try_for_each(|process| change(process, user, folder, &below, there))
    }
}

/// Whether the process still runs.
fn runs(process: &OwnedFd) -> bool {
    let mut one = libc::pollfd {
        fd: process.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one record of this frame's own, and no wait. A pidfd can be read once its process ended.
    unsafe { libc::poll(&mut one, 1, 0) == 0 }
}

/// What building a container takes, prepared before its process is made.
pub(super) struct Planned {
    /// The folder, as the host and the container's programs see it.
    pub(super) above: PathBuf,
    pub(super) path: CString,
    /// The same while the container's root is built.
    pub(super) above_at: CString,
    held_at: CString,
    host_at: CString,
    places_at: CString,
    /// The host's folder, opened by the container's process. Set in that process only.
    opened: Cell<RawFd>,
}

impl Planned {
    /// Opens the host's folder in the container's own mount namespace, before its new root covers it.
    ///
    /// # Safety
    ///
    /// Called in the container's process only. Only plain calls.
    pub(super) unsafe fn open(&self) -> bool {
        // SAFETY: the caller's contract; a string that ends in a zero byte.
        let fd = unsafe {
            let flags = libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC;
            libc::open(self.path.as_ptr(), flags)
        };
        self.opened.set(fd);
        fd >= 0
    }

    /// Makes the small file system in the new root, for the folders that are there at the start.
    ///
    /// # Safety
    ///
    /// As [`Planned::open`].
    pub(super) unsafe fn make(&self) -> bool {
        // SAFETY: the caller's contract; strings that end in a zero byte.
        unsafe {
            libc::mount(
                c"dsx".as_ptr(),
                self.above_at.as_ptr(),
                c"tmpfs".as_ptr(),
                PLAIN,
                c"mode=0755".as_ptr().cast(),
            ) == 0
        }
    }

    /// Holds the host's folder and the small file system out of reach, and has the programs inside
    /// see the latter as one that nobody changes.
    ///
    /// # Safety
    ///
    /// As [`Planned::open`], before the process enters its root.
    pub(super) unsafe fn hold(&self) -> bool {
        // SAFETY: the caller's contract; strings that end in a zero byte.
        unsafe {
            let none = std::ptr::null::<libc::c_char>();
            let mut source = [0u8; 32];
            fd_path(&mut source, self.opened.get());
            let bind = |from: *const libc::c_char, to: &CStr, flags: libc::c_ulong| {
                libc::mkdir(to.as_ptr(), 0o700) == 0
                    && libc::mount(
                        from,
                        to.as_ptr(),
                        none,
                        libc::MS_BIND | flags,
                        std::ptr::null(),
                    ) == 0
            };
            let held = libc::mkdir(self.held_at.as_ptr(), 0o700) == 0
                && bind(source.as_ptr().cast(), &self.host_at, libc::MS_REC)
                && bind(self.above_at.as_ptr(), &self.places_at, 0)
                && libc::chmod(self.held_at.as_ptr(), 0) == 0
                && libc::mount(
                    none,
                    self.above_at.as_ptr(),
                    none,
                    libc::MS_REMOUNT | libc::MS_BIND | libc::MS_RDONLY | PLAIN,
                    std::ptr::null(),
                ) == 0;
            libc::close(self.opened.get());
            held
        }
    }
}

/// Shows the host's `folder`, which is `below` what the container holds, in the one whose first
/// process is `process`, or takes it away (`there`), from a process that joins its namespaces for
/// this alone.
fn change(process: &OwnedFd, user: User, folder: &Path, below: &Path, there: bool) -> Result<()> {
    // The folders to make for it, from the top, and to remove after it, from the end.
    let mut places = Vec::new();
    let mut at = PathBuf::from(HELD_PLACES);
    for part in below.components() {
        at.push(part);
        places.push(c_path(&at)?);
    }
    let from = c_path(&Path::new(HELD_HOST).join(below))?;
    let to = c_path(folder)?;
    let pidfd = process.as_raw_fd();
    // SAFETY: the child runs only the plain calls below on what was made before, and ends.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(Error::last_os_error());
    }
    if pid > 0 {
        return joined(pid);
    }
    // SAFETY: the child of fork, with one thread: plain calls on strings made before, then it ends
    // with what failed.
    unsafe {
        let errno = || *libc::__errno_location();
        if !join(pidfd, user, libc::CLONE_NEWUSER | libc::CLONE_NEWNS) {
            libc::_exit(errno());
        }
        let empty = || {
            for place in places.iter().rev() {
                if libc::rmdir(place.as_ptr()) != 0 {
                    break;
                }
            }
        };
        if !there {
            // Not let go of later, as a mount that is in use could be: it fails then. One that is
            // not shown is gone already.
            if libc::umount2(to.as_ptr(), 0) != 0 && !matches!(errno(), libc::EINVAL | libc::ENOENT)
            {
                libc::_exit(errno());
            }
            empty();
            libc::_exit(0);
        }
        for place in &places {
            if libc::mkdir(place.as_ptr(), 0o755) == 0 {
                continue;
            }
            if errno() != libc::EEXIST {
                libc::_exit(errno());
            }
            // The last is there: the folder is shown already.
            if std::ptr::eq(place, places.last().unwrap_or(place)) {
                libc::_exit(0);
            }
        }
        if libc::mount(
            from.as_ptr(),
            to.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND | libc::MS_REC,
            std::ptr::null(),
        ) != 0
        {
            let why = errno();
            empty();
            libc::_exit(why);
        }
        libc::_exit(0)
    }
}
