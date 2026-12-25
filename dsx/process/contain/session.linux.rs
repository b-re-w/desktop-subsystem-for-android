//! The session of the user a container runs as, where the program that starts it is another
//! user's: the host's service, which has no session of its own.
//!
//! The container's program has that user's name, home and runtime folder (`/run/user/<uid>`) in
//! its environment, not the service's. Of the runtime folder it is shown what a program started
//! by the user is shown, each part alone and nothing else of the folder:
//!
//! - the sockets of the sound server, of PipeWire and of the session bus;
//! - the folder a program of the user's keeps the desktop's proxy settings in ([`share`]), read
//!   only.
//!
//! The host makes the runtime folder as the user signs in, and takes it away once they signed
//! out, so all of this may come and go while the container runs, and the folder of the next
//! session is another one. The container's `/run/user/<uid>` is therefore a folder of its own,
//! which is there throughout. The container also holds the host's `/run/user` as a slave mount:
//! Linux itself shows the runtime folder of each new session there. No program inside reaches
//! it, as it is below a folder nobody may enter ([`HELD`]) and no Landlock rule names it. The
//! host says when a mount is made or goes and when something is made in the runtime folder, and a
//! process that joins the container's namespaces then shows the part, or takes it away.

use super::outside::{join, joined};
use super::{c_path, fd_path, locked_flags, User};
use dsx_kernel::links::{hear, Hearing};
use dsx_proxy::host::Published;
use std::ffi::{CStr, CString, OsString};
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

/// Where the host has each signed in user's runtime folder.
const USERS: &str = "/run/user";
/// Where the container holds the host's [`USERS`]: `users` in a folder that nobody may enter.
/// Only a process that joins the container's user namespace has the privilege to.
const HELD: &str = "/.host-sessions";
const HELD_USERS: &str = "/.host-sessions/users";

/// The sockets of the user's session that the guest's devices use: the sound server's
/// (PipeWire's PulseAudio server), PipeWire's own, and the session bus (the portals).
const SOCKETS: &[&str] = &["pulse/native", "pipewire-0", "bus"];
/// The folders in the runtime folder that hold one of [`SOCKETS`].
const SOCKET_FOLDERS: &[&str] = &["pulse"];

/// The variables of a starter's environment that are of its own user or session, or of the
/// service manager's word to it alone: those that begin with one of the first, and the others.
const OWN_PREFIXES: &[&str] = &["XDG_", "PULSE_", "PIPEWIRE_", "SUDO_", "LISTEN_"];
const OWN: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "MAIL",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "NOTIFY_SOCKET",
    "CREDENTIALS_DIRECTORY",
];

/// One part of the runtime folder that the container is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Part {
    /// Its path in the runtime folder.
    pub(super) name: PathBuf,
    /// Whether it is a folder, shown read only, and not a socket.
    pub(super) folder: bool,
}

/// Which file a part is on the host, by its device and its number there, or `None` where the
/// session has none.
pub(super) type Is = Option<(u64, u64)>;

/// A user's session, whether they are signed in or not.
pub(super) struct Session {
    user: User,
    name: OsString,
    home: OsString,
    shell: OsString,
    folder: PathBuf,
    parts: Vec<Part>,
}

impl Session {
    /// The session of `user`, for the container `container`.
    pub(super) fn of(user: User, container: &str) -> Result<Self> {
        // SAFETY: zeros are a valid entry, which the call below fills.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let mut buffer = vec![0u8; 16 << 10];
        // SAFETY: every pointer is to this frame's own, and `buffer` is as long as it says.
        let failed = unsafe {
            libc::getpwuid_r(
                user.uid,
                &mut entry,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if failed != 0 {
            return Err(Error::from_raw_os_error(failed));
        }
        if found.is_null() {
            return Err(Error::new(
                ErrorKind::NotFound,
                "the host knows no such user",
            ));
        }
        let text = |value: *const libc::c_char| {
            if value.is_null() {
                return OsString::new();
            }
            // SAFETY: a string of the entry, in `buffer`, which ends in its zero byte.
            OsString::from_vec(unsafe { CStr::from_ptr(value) }.to_bytes().to_vec())
        };
        Ok(Self::with(
            user,
            container,
            [
                text(entry.pw_name),
                text(entry.pw_dir),
                text(entry.pw_shell),
            ],
        ))
    }

    fn with(user: User, container: &str, [name, home, shell]: [OsString; 3]) -> Self {
        let sockets = SOCKETS.iter().map(|name| Part {
            name: PathBuf::from(name),
            folder: false,
        });
        let proxy = Part {
            name: Published::folder_for(Path::new(""), container),
            folder: true,
        };
        Self {
            user,
            name,
            home,
            shell,
            folder: Path::new(USERS).join(user.uid.to_string()),
            parts: sockets.chain([proxy]).collect(),
        }
    }

    /// The runtime folder, on the host and in the container.
    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    /// The file the desktop's proxy settings are in while a program of the user's keeps them.
    pub(super) fn proxy_file(&self) -> Option<PathBuf> {
        let part = self.parts.iter().find(|part| part.folder)?;
        Some(Published::file_in(&self.folder.join(&part.name)))
    }

    /// The environment of the user's program, from the starter's: the same but for whose it is.
    pub(super) fn environment(
        &self,
        starter: impl Iterator<Item = (OsString, OsString)>,
    ) -> Vec<(OsString, OsString)> {
        let mut environment: Vec<_> = starter
            .filter(|(name, _)| {
                let name = name.to_string_lossy();
                !OWN.contains(&&*name) && !OWN_PREFIXES.iter().any(|own| name.starts_with(own))
            })
            .collect();
        let mut bus = OsString::from("unix:path=");
        bus.push(self.folder.join("bus"));
        environment.extend([
            ("HOME".into(), self.home.clone()),
            ("USER".into(), self.name.clone()),
            ("LOGNAME".into(), self.name.clone()),
            ("SHELL".into(), self.shell.clone()),
            ("XDG_RUNTIME_DIR".into(), self.folder.clone().into()),
            ("DBUS_SESSION_BUS_ADDRESS".into(), bus),
        ]);
        environment
    }

    /// What the host has now of each part.
    pub(super) fn now(&self) -> Vec<(Part, Is)> {
        self.parts
            .iter()
            .map(|part| (part.clone(), is(&self.folder, part)))
            .collect()
    }

    /// What building the container takes, whose root is at `root` meanwhile and is shown the
    /// parts `shown`.
    pub(super) fn plan(&self, root: &Path, shown: Vec<(Part, Is)>) -> Result<Planned> {
        let at = |path: &Path| c_path(&root.join(path.strip_prefix("/").unwrap_or(path)));
        Ok(Planned {
            shown,
            folder: c_path(&self.folder)?,
            folder_at: at(&self.folder)?,
            held_at: at(Path::new(HELD))?,
            held_users_at: at(Path::new(HELD_USERS))?,
        })
    }

    /// The host's word that this session may have changed, heard from now on: a mount made or
    /// gone, as the runtime folder is one, and what is made or removed in the folder.
    pub(super) fn changes(&self) -> Result<Changes> {
        let own = |fd: RawFd| {
            if fd < 0 {
                return Err(Error::last_os_error());
            }
            // SAFETY: made just now, and this function's own.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        };
        // The mounts of this thread, where the folder is looked for. `/proc/self` has those of the
        // program's first thread, which may be in another mount namespace.
        let mounts = File::open("/proc/thread-self/mountinfo")?;
        // SAFETY: plain flags; the result is checked.
        let all = own(unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) })?;
        // SAFETY: as above.
        let folders = own(unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) })?;
        // A change of the mounts is told as an exceptional condition, and only to the first who
        // asks after it. The file can always be read, so with that asked for as well, and edges
        // alone reported, a change stays reported until it is taken from `all`.
        let edges = (libc::EPOLLIN | libc::EPOLLPRI | libc::EPOLLET) as u32;
        for (fd, events) in [
            (mounts.as_raw_fd(), edges),
            (folders.as_raw_fd(), libc::EPOLLIN as u32),
        ] {
            let mut event = libc::epoll_event { events, u64: 0 };
            // SAFETY: both descriptors are open, and the event is read during the call.
            if unsafe { libc::epoll_ctl(all.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut event) } != 0
            {
                return Err(Error::last_os_error());
            }
        }
        let changes = Changes {
            all,
            _mounts: mounts,
            folders,
        };
        changes.watch(&self.folder);
        Ok(changes)
    }

    /// This session followed by `changes`, from when the container was shown `shown` of it.
    pub(super) fn follow(self, changes: Changes, shown: Vec<(Part, Is)>) -> Followed {
        Followed {
            user: self.user,
            folder: self.folder,
            changes,
            shown,
        }
    }
}

/// Which file `part` of the runtime folder `folder` is now. What is there under its name but is
/// not of its kind is not the part.
fn is(folder: &Path, part: &Part) -> Is {
    let about = std::fs::symlink_metadata(folder.join(&part.name)).ok()?;
    let kind = about.file_type();
    let right = if part.folder {
        kind.is_dir()
    } else {
        kind.is_socket()
    };
    right.then(|| (about.dev(), about.ino()))
}

/// What building a container takes of its user's session, prepared before its process is made.
pub(super) struct Planned {
    /// What the container is shown of the session as it starts.
    pub(super) shown: Vec<(Part, Is)>,
    /// The runtime folder as the container's programs see it, and while its root is built.
    pub(super) folder: CString,
    pub(super) folder_at: CString,
    held_at: CString,
    held_users_at: CString,
}

impl Planned {
    /// Holds the host's runtime folders in the container while its root is built, where the host
    /// has them at all, as a mount that follows the host's.
    ///
    /// # Safety
    ///
    /// Called in the container's process only, before it enters its root. Only plain calls.
    pub(super) unsafe fn hold(&self) -> bool {
        // SAFETY: the caller's contract; strings that end in a zero byte.
        unsafe {
            let users = libc::open(c"/run/user".as_ptr(), libc::O_PATH | libc::O_CLOEXEC);
            if users < 0 {
                return *libc::__errno_location() == libc::ENOENT;
            }
            let mut source = [0u8; 32];
            fd_path(&mut source, users);
            let held = libc::mkdir(self.held_at.as_ptr(), 0o700) == 0
                && libc::mkdir(self.held_users_at.as_ptr(), 0o700) == 0
                && libc::mount(
                    source.as_ptr().cast(),
                    self.held_users_at.as_ptr(),
                    std::ptr::null(),
                    libc::MS_BIND | libc::MS_REC,
                    std::ptr::null(),
                ) == 0
                && libc::chmod(self.held_at.as_ptr(), 0) == 0;
            libc::close(users);
            held
        }
    }
}

/// The host's word that a session may have changed ([`Session::changes`]).
pub(super) struct Changes {
    /// Both of the below, ready to be read when either has something to say.
    all: OwnedFd,
    _mounts: File,
    folders: OwnedFd,
}

impl Changes {
    /// Has the host tell of what is made or removed in the runtime folder `folder` and in the
    /// folders of its sockets, as they are now. One heard from already stays as it is, and the
    /// host forgets one that is gone.
    fn watch(&self, folder: &Path) {
        let mask = libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVED_TO
            | libc::IN_MOVED_FROM
            | libc::IN_ONLYDIR;
        let inside = SOCKET_FOLDERS.iter().map(|name| folder.join(name));
        for path in [PathBuf::from(USERS), folder.to_path_buf()]
            .into_iter()
            .chain(inside)
        {
            let Ok(path) = c_path(&path) else {
                continue;
            };
            // One that is not there now is watched once the folder above says it is.
            // SAFETY: an inotify descriptor and a path that ends in its zero byte.
            unsafe { libc::inotify_add_watch(self.folders.as_raw_fd(), path.as_ptr(), mask) };
        }
    }

    /// Takes everything told so far, which says no more than that something changed.
    fn take(&self) {
        let mut events = [libc::epoll_event { events: 0, u64: 0 }; 2];
        let mut buffer = [0u64; 512];
        // SAFETY: room for as many as said, and neither call waits.
        unsafe {
            libc::epoll_wait(self.all.as_raw_fd(), events.as_mut_ptr(), 2, 0);
            while libc::read(
                self.folders.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(&buffer),
            ) > 0
            {}
        }
    }
}

/// A session that a running container is shown the parts of.
pub(super) struct Followed {
    user: User,
    folder: PathBuf,
    changes: Changes,
    shown: Vec<(Part, Is)>,
}

impl Followed {
    /// Shows the container whose first process is `process` each part as the host has it.
    pub(super) fn hear(mut self, process: OwnedFd) -> Result<Hearing> {
        hear(self.changes.all.try_clone()?, move |_| {
            // Taken first, so that what changes from here on is told again. The folders are
            // watched before they are looked at, for the same reason.
            self.changes.take();
            self.changes.watch(&self.folder);
            for (part, was) in &mut self.shown {
                let now = is(&self.folder, part);
                if now == *was {
                    continue;
                }
                match show(&process, self.user, &self.folder, part, now.is_some()) {
                    Ok(()) => *was = now,
                    Err(why) => eprintln!(
                        "{} of the user's session cannot be shown to the guest: {why}",
                        part.name.display()
                    ),
                }
            }
            true
        })
    }
}

/// Shows `part` of the runtime folder `folder` as the host has it now in the container whose
/// first process is `process`, in place of the one shown before, or only takes that away where
/// the host has none (`there`), from a process that joins the container's namespaces for this.
fn show(process: &OwnedFd, user: User, folder: &Path, part: &Part, there: bool) -> Result<()> {
    let inside = folder.join(&part.name);
    let held = Path::new(HELD_USERS)
        .join(user.uid.to_string())
        .join(&part.name);
    // A read-only bind keeps the flags the host's mount has.
    let locked = if there && part.folder {
        locked_flags(&super::open_path(&inside)?)?
    } else {
        0
    };
    let above = c_path(inside.parent().unwrap_or(folder))?;
    let (inside, held) = (c_path(&inside)?, c_path(&held)?);
    let pidfd = process.as_raw_fd();
    // SAFETY: the child runs only the plain calls below on what was made before, and ends.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(Error::last_os_error());
    }
    if pid > 0 {
        return joined(pid);
    }
    // SAFETY: the child of fork, with one thread: plain calls on strings made before, then it
    // ends with what failed.
    unsafe {
        let errno = || *libc::__errno_location();
        if !join(pidfd, user, libc::CLONE_NEWUSER | libc::CLONE_NEWNS) {
            libc::_exit(errno());
        }
        let none = std::ptr::null::<libc::c_char>();
        let kind = if part.folder { libc::AT_REMOVEDIR } else { 0 };
        libc::umount2(inside.as_ptr(), libc::MNT_DETACH);
        libc::unlinkat(libc::AT_FDCWD, inside.as_ptr(), kind);
        if !there {
            libc::_exit(0);
        }
        if libc::mkdir(above.as_ptr(), 0o700) != 0 && errno() != libc::EEXIST {
            libc::_exit(errno());
        }
        if part.folder {
            if libc::mkdir(inside.as_ptr(), 0o700) != 0 {
                libc::_exit(errno());
            }
        } else {
            let fd = libc::open(
                inside.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_CLOEXEC,
                0o600,
            );
            if fd < 0 {
                libc::_exit(errno());
            }
            libc::close(fd);
        }
        let bound = libc::mount(
            held.as_ptr(),
            inside.as_ptr(),
            none,
            libc::MS_BIND,
            std::ptr::null(),
        ) == 0
            && (!part.folder
                || libc::mount(
                    none,
                    inside.as_ptr(),
                    none,
                    libc::MS_REMOUNT | libc::MS_BIND | libc::MS_RDONLY | locked,
                    std::ptr::null(),
                ) == 0);
        if !bound {
            let why = errno();
            libc::umount2(inside.as_ptr(), libc::MNT_DETACH);
            libc::unlinkat(libc::AT_FDCWD, inside.as_ptr(), kind);
            libc::_exit(why);
        }
        libc::_exit(0)
    }
}

/// What a program of the user's keeps in their runtime folder for a container that the host's
/// service runs for them.
pub(crate) struct Shared {
    _proxy: Published,
}

/// Keeps the desktop's proxy settings for the container `name`, in the runtime folder of this
/// program's user.
pub(crate) fn share(name: &str) -> Result<Shared> {
    let folder = Path::new(USERS).join(User::this().uid.to_string());
    Ok(Shared {
        _proxy: Published::start_for(&folder, name)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        let user = User {
            uid: 1234,
            gid: 1234,
        };
        Session::with(
            user,
            "test",
            ["ada".into(), "/home/ada".into(), "/bin/sh".into()],
        )
    }

    #[test]
    fn fr49_a_program_for_another_user_has_that_users_environment() {
        let starter = [
            ("PATH", "/usr/bin"),
            ("HOME", "/root"),
            ("USER", "root"),
            ("XDG_RUNTIME_DIR", "/run/user/0"),
            ("PULSE_SERVER", "unix:/run/user/0/pulse/native"),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/0/bus"),
            ("NOTIFY_SOCKET", "/run/systemd/notify"),
            ("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/run/bus"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let mut has = session().environment(starter.into_iter());
        has.sort();
        let mut wanted = [
            ("PATH", "/usr/bin"),
            ("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/run/bus"),
            ("HOME", "/home/ada"),
            ("USER", "ada"),
            ("LOGNAME", "ada"),
            ("SHELL", "/bin/sh"),
            ("XDG_RUNTIME_DIR", "/run/user/1234"),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1234/bus"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        wanted.sort();
        assert_eq!(has, wanted);
    }

    #[test]
    fn fr28_the_container_looks_for_the_settings_where_the_users_program_keeps_them() {
        let folder = Published::folder_for(Path::new("/run/user/1234"), "test");
        assert_eq!(session().proxy_file(), Some(Published::file_in(&folder)));
    }

    #[test]
    fn fr49_a_part_is_only_what_has_its_kind() {
        let folder = std::env::temp_dir().join(format!("dsx-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let part = |folder| Part {
            name: "bus".into(),
            folder,
        };
        assert_eq!(is(&folder, &part(false)), None);
        std::fs::write(folder.join("bus"), b"no socket").unwrap();
        assert_eq!(is(&folder, &part(false)), None);
        std::fs::remove_file(folder.join("bus")).unwrap();
        let _listening = std::os::unix::net::UnixListener::bind(folder.join("bus")).unwrap();
        assert!(is(&folder, &part(false)).is_some());
        assert_eq!(is(&folder, &part(true)), None);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
