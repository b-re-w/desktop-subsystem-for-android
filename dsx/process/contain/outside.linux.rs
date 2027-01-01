//! What the program that started a container does for it from outside, for as long as it runs:
//!
//! - **The cameras the host gains and loses.** The container's `/dev` holds the host's devices
//!   it was given one by one, so a Video4Linux2 or media controller node the host makes later is
//!   not in it. The host's `/dev` tells of each node made, removed or given other access
//!   (inotify), and a process that joins the container's namespaces shows the node there, or
//!   takes it away, from the host's `/dev` the container holds out of its programs' reach. The
//!   container's `/dev` then tells its own watchers that it changed.
//! - **The pressure files.** Linux lets a pressure trigger have a window of any length only on
//!   a file opened with the privilege to use more of the computer's resources
//!   (`CAP_SYS_RESOURCE`). The container's user namespace is this program's (or, for another
//!   user's container, one this program's administrator owns), so a process of this program's
//!   that joins it has that privilege there, opens the file, and gives it to the kernel's
//!   process, which writes its trigger into it.
//! - **Who the host's service is.** Inside the container's user namespace Linux shows root and
//!   every other user the namespace does not map as one user, so the kernel's process cannot
//!   tell the host's service from them by the other end of a connection. It sends the connection
//!   over the same socket, and this program, outside that namespace, says whether its other end
//!   is root.
//! - **The devices on USB**, where this program was told to lend them ([`lend_usb`]). `/dev/bus/usb` is not in the
//!   container. The kernel's process names one by its bus and its number, and gets a file of it that can take no
//!   driver of the host's away.
//! - **A thread's debug registers.** No program inside may trace another, so the guest's kernel has
//!   no way to give a guest thread a debugger's breakpoints. A process of this program's that joins
//!   the container's namespaces may, and does it for the threads of its guest processes alone. The
//!   three questions of `debug.linux.rs` are all that can be asked: how many registers the host
//!   gives, which breakpoint was met, and to set the registers or clear them.
//! - **The desktop's proxy settings.** The desktop keeps them in the user's home or in dconf's
//!   database, which the container does not hold. This program follows them and keeps them in a
//!   file of a folder the container is shown, read only, which the guest's processes read for
//!   each connection a program asks them for (`dsx_proxy::host::Published`).
//! - **The user's session**, where the container is another user's than this program's: what of it
//!   the container is shown, as the user signs out and in again (`session.linux.rs`).
//! - **The host's own addresses**, which the container's guard keeps its programs from
//!   (`guard.linux.rs`): the host tells of each address it gains or loses, and the guard's
//!   table follows.
//!
//! All are told by the host's events: nothing is looked at on a timer. Each joining process is
//! made for the one thing and ends with it, as a process with threads may not join a user
//! namespace.

use super::{served_node, User};
use crate::debug::{Ask, QUESTION_MOST};
use dsx_kernel::links::{hear, Hearing};
use std::ffi::CString;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where the container holds the host's `/dev`, out of its programs' reach: no Landlock rule
/// lets them open or list anything there.
pub(super) const HOST_DEVICES: &str = "/.host-devices";

/// The host's pressure file of all its programs.
const HOST_PRESSURE: &str = "/proc/pressure/memory";

/// The host's word for each node made, removed or given other access under its `/dev`, from
/// before the container is made, so no node made meanwhile is missed.
pub(super) fn watch_devices() -> Result<OwnedFd> {
    // SAFETY: plain flags; the result is checked.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
    if fd < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mask = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_ATTRIB
        | libc::IN_MOVED_TO
        | libc::IN_MOVED_FROM;
    // SAFETY: an inotify descriptor and a path that ends in its zero byte.
    if unsafe { libc::inotify_add_watch(fd.as_raw_fd(), c"/dev".as_ptr(), mask) } < 0 {
        return Err(Error::last_os_error());
    }
    Ok(fd)
}

/// The two ends of the socket over which the kernel's process asks for pressure files: the
/// container's, which its program keeps, and this program's.
pub(super) fn opener() -> Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for both.
    if unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            ends.as_mut_ptr(),
        )
    } != 0
    {
        return Err(Error::last_os_error());
    }
    // SAFETY: both were made just now and are this function's own.
    Ok(unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) })
}

/// What a container's program has from outside until it ends.
pub(super) struct Outside {
    _heard: Vec<Hearing>,
    /// What keeps the container from the host's own services.
    _guard: Option<super::keeper::Kept>,
    /// The desktop's proxy settings, kept for the container's programs.
    _proxy: Option<dsx_proxy::host::Published>,
}

/// Keeps the desktop's proxy settings for a container's programs, in a folder of the user's
/// runtime folder, which only the user may open and the host empties when the user's session
/// ends. `None` where the user has no such folder: the programs follow the environment then.
pub(super) fn publish_proxy() -> Option<dsx_proxy::host::Published> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|it| it.is_absolute())?;
    dsx_proxy::host::Published::start(&runtime)
        .inspect_err(|why| {
            eprintln!("the guest follows the environment's proxy settings alone: {why}")
        })
        .ok()
}

/// Follows the container whose first process is `process` (a pidfd): the host's devices told of
/// by `devices`, and the pressure files the kernel's process asks for over `opener`, of its
/// control group `group` where it has one, and the host's addresses its `guard` keeps the
/// container from, where it has one. `guests_run` is the program of its guest processes, whose
/// threads alone are given breakpoints.
#[allow(clippy::too_many_arguments)]
pub(super) fn follow(
    process: &OwnedFd,
    user: User,
    devices: Option<OwnedFd>,
    opener: Option<OwnedFd>,
    group: Option<PathBuf>,
    guard: Option<super::keeper::Kept>,
    proxy: Option<dsx_proxy::host::Published>,
    session: Option<super::session::Followed>,
    guests_run: Option<PathBuf>,
) -> Outside {
    let mut heard = Vec::new();
    let guard = guard.and_then(|guard| {
        guard
            .follow()
            .inspect_err(|why| eprintln!("the guard does not follow the host's addresses: {why}"))
            .ok()
    });
    if let Some(devices) = devices {
        match process
            .try_clone()
            .and_then(|process| follow_devices(devices, process, user))
        {
            Ok(hearing) => heard.push(hearing),
            Err(why) => eprintln!("cameras the host gains are not shown to the guest: {why}"),
        }
    }
    if let Some(session) = session {
        match process
            .try_clone()
            .and_then(|process| session.hear(process))
        {
            Ok(hearing) => heard.push(hearing),
            Err(why) => {
                eprintln!("a session the user begins anew is not shown to the guest: {why}")
            }
        }
    }
    if let Some(opener) = opener {
        match process
            .try_clone()
            .and_then(|process| serve_pressure(opener, process, user, group, guests_run))
        {
            Ok(hearing) => heard.push(hearing),
            Err(why) => eprintln!("the guest's pressure files cannot be opened for it: {why}"),
        }
    }
    Outside {
        _heard: heard,
        _guard: guard,
        _proxy: proxy,
    }
}

fn follow_devices(devices: OwnedFd, process: OwnedFd, user: User) -> Result<Hearing> {
    hear(devices, move |fd: RawFd| {
        let mut buffer = [0u64; 512];
        let bytes = std::mem::size_of_val(&buffer);
        loop {
            // SAFETY: the buffer is this frame's own and as long as `bytes`.
            let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), bytes) };
            if read <= 0 {
                // Nothing more now (EAGAIN), or the watch ended with the host's `/dev`.
                return read < 0 && Error::last_os_error().raw_os_error() == Some(libc::EAGAIN);
            }
            // SAFETY: the bytes the call wrote, as bytes.
            let events =
                unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), read as usize) };
            for name in inotify_names(events) {
                if !served_node(&String::from_utf8_lossy(name)) {
                    continue;
                }
                // Whatever the event said, the node is shown while the host has it: one made,
                // or given other access, is there afterwards, and one removed is not.
                let host = PathBuf::from("/dev").join(std::ffi::OsStr::from_bytes(name));
                if let Err(why) = show(&process, user, name, host.exists()) {
                    eprintln!(
                        "the host's {} cannot be shown to the guest: {why}",
                        host.display()
                    );
                }
            }
        }
    })
}

/// The name of each event of a buffer of inotify's.
fn inotify_names(buffer: &[u8]) -> Vec<&[u8]> {
    const HEADER: usize = std::mem::size_of::<libc::inotify_event>();
    let mut events = Vec::new();
    let mut at = 0;
    while at + HEADER <= buffer.len() {
        let word = |offset: usize| {
            let mut bytes = [0; 4];
            bytes.copy_from_slice(&buffer[at + offset..at + offset + 4]);
            u32::from_ne_bytes(bytes)
        };
        // wd, mask, cookie, then the name's length, each four bytes.
        let length = word(12) as usize;
        let Some(name) = buffer.get(at + HEADER..at + HEADER + length) else {
            break;
        };
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        events.push(&name[..end]);
        at += HEADER + length;
    }
    events
}

/// The waiting of this program for a joining process it made: what it ended with.
pub(super) fn joined(pid: libc::pid_t) -> Result<()> {
    let mut status = 0;
    loop {
        // SAFETY: `status` is this frame's own; the process is this program's child.
        if unsafe { libc::waitpid(pid, &mut status, 0) } == pid {
            break;
        }
        let error = Error::last_os_error();
        if error.raw_os_error() != Some(libc::EINTR) {
            return Err(error);
        }
    }
    match (libc::WIFEXITED(status), libc::WEXITSTATUS(status)) {
        (true, 0) => Ok(()),
        (true, errno) => Err(Error::from_raw_os_error(errno)),
        _ => Err(Error::from_raw_os_error(libc::ECHILD)),
    }
}

/// Has this process, a child of fork with one thread, join `namespaces` of the container whose
/// first process is `pidfd` and that runs as `user`.
///
/// The host's service first becomes that user, whose namespaces they are: it is root without
/// the privilege to look into another user's processes or to administer the host, and the owner
/// of a namespace needs neither.
///
/// # Safety
///
/// Called in a child of fork only. Only plain calls.
pub(super) unsafe fn join(pidfd: RawFd, user: User, namespaces: libc::c_int) -> bool {
    // SAFETY: the caller's contract. The calls are the kernel's own, as the C library's would
    // speak with threads that a child of fork does not have.
    unsafe {
        if libc::geteuid() != user.uid
            && (libc::syscall(libc::SYS_setresgid, user.gid, user.gid, user.gid) != 0
                || libc::syscall(libc::SYS_setresuid, user.uid, user.uid, user.uid) != 0)
        {
            return false;
        }
        libc::setns(pidfd, namespaces) == 0
    }
}

/// Shows the host's node `name` in the container whose process is `process` where it is not yet
/// (`there`), or takes it away, and tells the container's watchers of `/dev` that it changed,
/// from a process that joins the container's namespaces for this alone.
fn show(process: &OwnedFd, user: User, name: &[u8], there: bool) -> Result<()> {
    let mut inside = b"/dev/".to_vec();
    inside.extend_from_slice(name);
    let mut from = HOST_DEVICES.as_bytes().to_vec();
    from.push(b'/');
    from.extend_from_slice(name);
    let inside = CString::new(inside).map_err(|_| Error::from_raw_os_error(libc::EINVAL))?;
    let from = CString::new(from).map_err(|_| Error::from_raw_os_error(libc::EINVAL))?;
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
        // The container's `/dev` is its user's: what is made there is theirs.
        libc::setfsgid(user.gid);
        libc::setfsuid(user.uid);
        let none = std::ptr::null::<libc::c_char>();
        if there {
            let fd = libc::open(
                inside.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_CLOEXEC,
                0o644,
            );
            if fd >= 0 {
                libc::close(fd);
                if libc::mount(
                    from.as_ptr(),
                    inside.as_ptr(),
                    none,
                    libc::MS_BIND,
                    std::ptr::null(),
                ) != 0
                {
                    let why = errno();
                    libc::unlink(inside.as_ptr());
                    libc::_exit(why);
                }
            } else if errno() != libc::EEXIST {
                libc::_exit(errno());
            }
        } else {
            libc::umount2(inside.as_ptr(), libc::MNT_DETACH);
            libc::unlink(inside.as_ptr());
        }
        // The container's watchers of `/dev` hear that it changed: a node made there was a
        // plain file until the host's node was put over it.
        if libc::utimensat(libc::AT_FDCWD, c"/dev".as_ptr(), std::ptr::null(), 0) != 0 {
            libc::_exit(errno());
        }
        libc::_exit(0)
    }
}

fn serve_pressure(
    opener: OwnedFd,
    process: OwnedFd,
    user: User,
    group: Option<PathBuf>,
    guests_run: Option<PathBuf>,
) -> Result<Hearing> {
    let group = group
        .map(|group| CString::new(group.join("memory.pressure").as_os_str().as_bytes()))
        .transpose()
        .map_err(|_| Error::from_raw_os_error(libc::EINVAL))?;
    let host = CString::new(HOST_PRESSURE).map_err(|_| Error::from_raw_os_error(libc::EINVAL))?;
    let numbers = numbers(&process)?;
    hear(opener, move |fd: RawFd| {
        loop {
            let (got, question, given) = asked(fd);
            if got <= 0 {
                // Nothing more now, or the kernel's process ended.
                return got < 0 && Error::last_os_error().raw_os_error() == Some(libc::EAGAIN);
            }
            let Some(question) = question else {
                // SAFETY: a descriptor of this program's; the reply is made of plain values.
                unsafe { reply(fd, -1, libc::EINVAL) };
                continue;
            };
            let which = question[0];
            if which == dsx_kernel::pressure::CHECK_SERVICE {
                let service = given
                    .as_ref()
                    .is_some_and(|it| peer_is_root(it.as_raw_fd()));
                // SAFETY: a descriptor of this program's; the reply is made of plain values.
                unsafe { reply(fd, -1, if service { 0 } else { libc::EACCES }) };
                continue;
            }
            // Only that question comes with a descriptor; one that came with another goes.
            drop(given);
            if which == dsx_kernel::pressure::DEBUG {
                let done = match (Ask::of(&question[..got as usize]), &guests_run) {
                    (None, _) => Err(Error::from_raw_os_error(libc::EINVAL)),
                    // No thread here is known to be a guest's.
                    (Some(_), None) => Err(Error::from_raw_os_error(libc::EPERM)),
                    (Some((_, Ask::Count)), _) => {
                        crate::debug::counted().and_then(|it| answer(fd, it))
                    }
                    (Some((thread, ask)), Some(program)) => {
                        let program = program.as_os_str().as_bytes();
                        debug(fd, &process, user, &numbers, (thread, &ask), program)
                    }
                };
                if let Err(why) = done {
                    // SAFETY: as above.
                    unsafe { reply(fd, -1, why.raw_os_error().unwrap_or(libc::EIO)) };
                }
                continue;
            }
            if which == dsx_kernel::pressure::OPEN_USB {
                let device = (got == 3 && LENDS_USB.load(Ordering::Relaxed))
                    .then(|| open_usb(fd, user, question[1], question[2]));
                if let Err(why) = device.unwrap_or(Err(ErrorKind::PermissionDenied.into())) {
                    // SAFETY: as above.
                    unsafe { reply(fd, -1, why.raw_os_error().unwrap_or(libc::EACCES)) };
                }
                continue;
            }
            let path = match which {
                dsx_kernel::pressure::OPEN_GROUP => group.as_ref(),
                dsx_kernel::pressure::OPEN_HOST => Some(&host),
                _ => None,
            };
            let Some(path) = path else {
                // SAFETY: a descriptor of this program's; the reply is made of plain values.
                unsafe { reply(fd, -1, libc::ENOENT) };
                continue;
            };
            if let Err(why) = open_pressure(fd, process.as_raw_fd(), path) {
                // SAFETY: as above.
                unsafe { reply(fd, -1, why.raw_os_error().unwrap_or(libc::EIO)) };
            }
        }
    })
}

/// One question of the kernel's process over `socket`: how many bytes came (0 at its end, less
/// with the host's error), the bytes, and the descriptor that came with them, where one did. No
/// bytes where more came than any question has: whoever asks is trusted with nothing here, so no
/// descriptor past the one may stay open in this program.
fn asked(socket: RawFd) -> (isize, Option<[u8; QUESTION_MOST]>, Option<OwnedFd>) {
    let mut question = [0u8; QUESTION_MOST];
    let mut part = libc::iovec {
        iov_base: question.as_mut_ptr().cast(),
        iov_len: question.len(),
    };
    let mut control = [0u64; 4];
    // SAFETY: a zeroed header is valid; its pointers are set below to this frame's own.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut part;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    // The length of one descriptor's message, not the space it takes, which another would fit in:
    // the host's kernel closes those that have no room.
    // SAFETY: plain arithmetic of the header's size.
    message.msg_controllen = unsafe { libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) } as _;
    // SAFETY: every pointer of `message` is to this frame's own, as long as it says.
    let got = unsafe { libc::recvmsg(socket, &mut message, libc::MSG_CMSG_CLOEXEC) };
    if got < 0 {
        return (got, None, None);
    }
    // A message of no bytes may carry a descriptor too, which is owned as any other.
    // SAFETY: the header the call filled, with its control buffer this frame's own.
    let header = unsafe { libc::CMSG_FIRSTHDR(&message) };
    // SAFETY: as above; a message of rights here carries one descriptor.
    let given = (!header.is_null()
        && unsafe { (*header).cmsg_level == libc::SOL_SOCKET }
        && unsafe { (*header).cmsg_type == libc::SCM_RIGHTS })
    .then(|| unsafe { std::ptr::read_unaligned(libc::CMSG_DATA(header).cast::<RawFd>()) })
    // SAFETY: the descriptor the message gave this program, which nothing else holds.
    .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
    let whole = message.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) == 0;
    (got, whole.then_some(question), given)
}

/// Where the host's kernel shows the PID namespace of the container whose first process is
/// `process`: the one of the processes that one starts. A process of its own that makes the
/// namespaces is in none of them itself but the host's, so joining what it is in would give a
/// number from the container the host's meaning.
fn numbers(process: &OwnedFd) -> Result<CString> {
    let about = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", process.as_raw_fd()))?;
    let id: u32 = about
        .lines()
        .find_map(|line| line.strip_prefix("Pid:")?.trim().parse().ok())
        .ok_or_else(|| Error::from_raw_os_error(libc::ESRCH))?;
    CString::new(format!("/proc/{id}/ns/pid_for_children"))
        .map_err(|_| Error::from_raw_os_error(libc::EINVAL))
}

/// Has this process, a child of fork with one thread, join the user and mount namespaces of the
/// container whose first process is `pidfd` and that runs as `user`, and its children the PID
/// namespace at `numbers`.
///
/// # Safety
///
/// Called in a child of fork only. Only plain calls.
unsafe fn join_all(pidfd: RawFd, user: User, numbers: &CString) -> bool {
    // SAFETY: the caller's contract.
    unsafe {
        // The host's `/proc` shows the namespace to its owner, and is gone with the host's mounts.
        if !join(pidfd, user, libc::CLONE_NEWUSER) {
            return false;
        }
        let fd = libc::open(numbers.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        // The process is joined once more after its number was used, which fails when it has
        // ended: the number was not another's, then.
        fd >= 0
            && libc::setns(fd, libc::CLONE_NEWPID) == 0
            && libc::close(fd) == 0
            && libc::setns(pidfd, libc::CLONE_NEWNS) == 0
    }
}

/// Answers a question of a thread's registers over `socket` with `number`.
fn answer(socket: RawFd, number: u64) -> Result<()> {
    let mut bytes = [0u8; 12];
    bytes[4..].copy_from_slice(&number.to_ne_bytes());
    // SAFETY: the bytes are this frame's own.
    let sent = unsafe {
        libc::send(
            socket,
            bytes.as_ptr().cast(),
            bytes.len(),
            libc::MSG_NOSIGNAL,
        )
    };
    if sent < 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// Asks `ask` of the container's thread `thread`, as the container numbers it, and answers over
/// `socket`: in a process made for it, whose own child is in the container's PID namespace, which
/// is at `numbers`, sees its `/proc`, and takes nothing but a thread of one of its guest processes,
/// which run `program` ([`crate::debug::inside`]).
fn debug(
    socket: RawFd,
    process: &OwnedFd,
    user: User,
    numbers: &CString,
    (thread, ask): (u32, &Ask),
    program: &[u8],
) -> Result<()> {
    // SAFETY: the child runs only the plain calls below on what was made before, and ends.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(Error::last_os_error());
    }
    if pid > 0 {
        return joined(pid);
    }
    // SAFETY: the child of fork, with one thread: plain calls on what was made before. It ends
    // with 0 only once the answer is given.
    unsafe {
        let errno = || *libc::__errno_location();
        // A copy of this program's memory among the container's processes: none may look into it.
        if !join_all(process.as_raw_fd(), user, numbers)
            || libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) != 0
        {
            libc::_exit(errno());
        }
        let inside = libc::fork();
        if inside < 0 {
            libc::_exit(errno());
        }
        if inside > 0 {
            libc::_exit(match joined(inside) {
                Ok(()) => 0,
                Err(why) => why.raw_os_error().unwrap_or(libc::EIO),
            });
        }
        let done = crate::debug::inside(thread, ask, program).and_then(|it| answer(socket, it));
        libc::_exit(match done {
            Ok(()) => 0,
            Err(why) => why.raw_os_error().unwrap_or(libc::EIO),
        })
    }
}

/// Whether the other end of the connected Unix socket `fd` is the host's administrator, as this
/// program sees it: outside the container's user namespace, where Linux shows each user as who
/// they are.
fn peer_is_root(fd: RawFd) -> bool {
    let mut who = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: room of the size given.
    let known = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::from_mut(&mut who).cast(),
            &mut length,
        )
    } == 0;
    known && who.uid == 0
}

/// Opens `path` with the privilege the container's user namespace gives, in a process made for
/// it, which gives the file to the kernel's process over `socket`.
fn open_pressure(socket: RawFd, pidfd: RawFd, path: &CString) -> Result<()> {
    // SAFETY: the child runs only the plain calls below on what was made before, and ends.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(Error::last_os_error());
    }
    if pid > 0 {
        return joined(pid);
    }
    // SAFETY: the child of fork, with one thread: plain calls on what was made before.
    unsafe {
        // The host's administrator has the privilege already; the user has it in the
        // container's namespace, which is theirs.
        if libc::geteuid() != 0 && libc::setns(pidfd, libc::CLONE_NEWUSER) != 0 {
            reply(socket, -1, *libc::__errno_location());
            libc::_exit(0);
        }
        let file = libc::open(
            path.as_ptr(),
            libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
        );
        if file < 0 {
            reply(socket, -1, *libc::__errno_location());
        } else {
            reply(socket, file, 0);
        }
        libc::_exit(0)
    }
}

/// Whether the kernel's process may have devices on USB. A container lends none until it is said.
static LENDS_USB: AtomicBool = AtomicBool::new(false);

/// Lends the host's devices on USB to the containers that this program starts from now on.
pub(crate) fn lend_usb() {
    LENDS_USB.store(true, Ordering::Relaxed);
}

/// Opens the device that is `number` on `bus` with `user`'s rights, and gives it to the kernel's process over
/// `socket`. It is no hub, and the file can take no driver of the host's from it: what a keyboard, a mouse or a
/// key for signing in says goes to the driver that has it, which so nobody who has the file can change.
fn open_usb(socket: RawFd, user: User, bus: u8, number: u8) -> Result<()> {
    let path = CString::new(format!("/dev/bus/usb/{bus:03}/{number:03}"))?;
    // SAFETY: the child runs only the plain calls below on what was made before, and ends.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(Error::last_os_error());
    }
    if pid > 0 {
        return joined(pid);
    }
    // SAFETY: the child of fork, with one thread: plain calls on what was made before.
    unsafe {
        let errno = || *libc::__errno_location();
        if libc::geteuid() != user.uid
            && (libc::syscall(libc::SYS_setgroups, 0, std::ptr::null::<libc::gid_t>()) != 0
                || libc::syscall(libc::SYS_setresgid, user.gid, user.gid, user.gid) != 0
                || libc::syscall(libc::SYS_setresuid, user.uid, user.uid, user.uid) != 0)
        {
            reply(socket, -1, errno());
            libc::_exit(0);
        }
        let file = libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
        let mut descriptor = [0u8; 18];
        let all = u32::MAX;
        if file < 0 {
            reply(socket, -1, errno());
        } else if libc::pread(file, descriptor.as_mut_ptr().cast(), 18, 0) != 18
            || descriptor[4] == HUB
        {
            reply(socket, -1, libc::EACCES);
        } else if libc::ioctl(file, KEEP_DRIVERS as _, &all) != 0 {
            reply(socket, -1, errno());
        } else {
            reply(socket, file, 0);
        }
        libc::_exit(0)
    }
}

/// The class of a hub in a device's descriptor.
const HUB: u8 = 9;
/// USBDEVFS_DROP_PRIVILEGES: the file takes no interface from a driver from then on.
const KEEP_DRIVERS: libc::c_ulong = 0x4004_551e;

/// Sends the kernel's process the file `file`, or `errno` where there is none (`file` < 0).
///
/// # Safety
///
/// `socket` is open. Only plain calls on this frame's own: it runs in a child of fork too.
unsafe fn reply(socket: RawFd, file: RawFd, errno: i32) {
    let mut errno = errno;
    let mut part = libc::iovec {
        iov_base: std::ptr::from_mut(&mut errno).cast(),
        iov_len: std::mem::size_of::<i32>(),
    };
    let mut control = [0u64; 4];
    // SAFETY: the caller's contract; every pointer is to this frame's own.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        if file >= 0 {
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<RawFd>(), file);
        }
        libc::sendmsg(socket, &message, libc::MSG_NOSIGNAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both ends of a connected pair of Unix sockets of `kind`.
    fn pair(kind: libc::c_int) -> (OwnedFd, OwnedFd) {
        let mut ends = [0; 2];
        // SAFETY: `ends` has room for both.
        let made = unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                kind | libc::SOCK_CLOEXEC,
                0,
                ends.as_mut_ptr(),
            )
        };
        assert_eq!(made, 0);
        // SAFETY: made just now, and this test's own.
        unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) }
    }

    #[test]
    fn fr49_the_starter_says_whether_a_connection_is_the_hosts_service() {
        let (kernel, starter) = pair(libc::SOCK_SEQPACKET);
        let (connection, _other_end) = pair(libc::SOCK_STREAM);
        // The kernel's question, with the connection.
        let mut which = dsx_kernel::pressure::CHECK_SERVICE;
        let mut part = libc::iovec {
            iov_base: std::ptr::from_mut(&mut which).cast(),
            iov_len: 1,
        };
        let mut control = [0u64; 4];
        // SAFETY: a zeroed header is valid; every pointer is this frame's own.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = &mut part;
            message.msg_iovlen = 1;
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
            std::ptr::write_unaligned(
                libc::CMSG_DATA(header).cast::<RawFd>(),
                connection.as_raw_fd(),
            );
            assert_eq!(libc::sendmsg(kernel.as_raw_fd(), &message, 0), 1);
        }
        let (got, asked_for, given) = asked(starter.as_raw_fd());
        assert_eq!(
            (got, asked_for.map(|it| it[0])),
            (1, Some(dsx_kernel::pressure::CHECK_SERVICE))
        );
        let given = given.expect("the connection came with the question");
        // The other end is this test's own process: the service only where it runs as root.
        // SAFETY: the call only answers.
        let root = unsafe { libc::geteuid() } == 0;
        assert_eq!(peer_is_root(given.as_raw_fd()), root);
        // A descriptor that is no socket has no other end, and is nobody's.
        let (reading, _writing) = {
            let mut ends = [0; 2];
            // SAFETY: `ends` has room for both.
            assert_eq!(
                unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) },
                0
            );
            // SAFETY: made just now, and this test's own.
            unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) }
        };
        assert!(!peer_is_root(reading.as_raw_fd()));
    }

    #[test]
    fn fr49_no_thread_is_traced_in_a_container_whose_guest_program_nobody_named() {
        let (kernel, starter) = pair(libc::SOCK_SEQPACKET);
        // This process stands for the container's first one. It would be found, so what refuses is
        // that nobody said which program the guest processes run.
        // SAFETY: a plain call about this process; the result is checked.
        let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, libc::getpid(), 0) } as RawFd;
        assert!(pidfd >= 0);
        // SAFETY: made just now, and this test's own.
        let process = unsafe { OwnedFd::from_raw_fd(pidfd) };
        let _serving = serve_pressure(starter, process, User::this(), None, None).unwrap();
        // SAFETY: a plain call.
        let thread = unsafe { libc::gettid() } as u32;
        let question = |asked: u8, thread: u32, registers: usize| {
            let mut bytes = vec![dsx_kernel::pressure::DEBUG, asked];
            bytes.extend_from_slice(&thread.to_le_bytes());
            bytes.resize(bytes.len() + registers, 0);
            bytes
        };
        // How many there are, which one was met, and new ones: nothing is answered.
        for question in [
            question(0, 0, 0),
            question(1, thread, 0),
            question(2, thread, QUESTION_MOST - 6),
        ] {
            assert!(Ask::of(&question).is_some(), "{question:?} is no question");
            let mut answer = [0u8; 12];
            // SAFETY: the bytes are this frame's own, with room for an answer.
            let got = unsafe {
                let fd = kernel.as_raw_fd();
                assert_eq!(
                    libc::send(fd, question.as_ptr().cast(), question.len(), 0),
                    question.len() as isize
                );
                libc::recv(fd, answer.as_mut_ptr().cast(), answer.len(), 0)
            };
            // The host's error alone, with no number after it.
            assert_eq!(got, 4);
            assert_eq!(answer[..4], libc::EPERM.to_ne_bytes());
        }
    }

    #[test]
    fn fr52_a_question_leaves_no_descriptor_open_in_the_starter() {
        let (kernel, starter) = pair(libc::SOCK_SEQPACKET);
        // Each descriptor sent is of this file, which nothing else in the tests has open.
        // SAFETY: a name that ends in its zero byte; the result is checked.
        let file = unsafe { libc::memfd_create(c"question".as_ptr(), libc::MFD_CLOEXEC) };
        assert!(file >= 0);
        // SAFETY: made just now, and this test's own.
        let file = unsafe { OwnedFd::from_raw_fd(file) };
        let open = || {
            std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .filter_map(|it| std::fs::read_link(it.unwrap().path()).ok())
                .filter(|it| it.to_string_lossy().starts_with("/memfd:question"))
                .count()
        };
        assert_eq!(open(), 1);
        let send = |bytes: &[u8], count: usize| {
            let mut part = libc::iovec {
                iov_base: bytes.as_ptr().cast_mut().cast(),
                iov_len: bytes.len(),
            };
            let mut control = [0u64; 8];
            let length = (count * std::mem::size_of::<RawFd>()) as u32;
            // SAFETY: a zeroed header is valid; every pointer is this frame's own, with room for
            // the descriptors.
            unsafe {
                assert!(libc::CMSG_SPACE(length) as usize <= std::mem::size_of_val(&control));
                let mut message: libc::msghdr = std::mem::zeroed();
                message.msg_iov = &mut part;
                message.msg_iovlen = 1;
                message.msg_control = control.as_mut_ptr().cast();
                message.msg_controllen = libc::CMSG_SPACE(length) as _;
                let header = libc::CMSG_FIRSTHDR(&message);
                (*header).cmsg_level = libc::SOL_SOCKET;
                (*header).cmsg_type = libc::SCM_RIGHTS;
                (*header).cmsg_len = libc::CMSG_LEN(length) as _;
                for index in 0..count {
                    let place = libc::CMSG_DATA(header).cast::<RawFd>().add(index);
                    std::ptr::write_unaligned(place, file.as_raw_fd());
                }
                assert_eq!(
                    libc::sendmsg(kernel.as_raw_fd(), &message, 0),
                    bytes.len() as isize
                );
            }
        };
        let which = [dsx_kernel::pressure::CHECK_SERVICE];
        // One is taken, and owned; more are a wrong question, and none of them stays.
        send(&which, 1);
        let (_, question, given) = asked(starter.as_raw_fd());
        assert!(question.is_some() && given.is_some());
        assert_eq!(open(), 2);
        drop(given);
        for count in [2, 4, 10] {
            send(&which, count);
            let (got, question, given) = asked(starter.as_raw_fd());
            assert_eq!(got, 1);
            assert!(question.is_none(), "{count} descriptors were a question");
            drop(given);
            assert_eq!(open(), 1, "{count} descriptors came and some stayed");
        }
        // A message of no bytes looks like the socket's end, and leaves none either.
        send(&[], 1);
        let (got, _, given) = asked(starter.as_raw_fd());
        assert_eq!(got, 0);
        drop(given);
        assert_eq!(open(), 1, "a descriptor that came with no bytes stayed");
        // More bytes than any question has are a wrong question too.
        send(&[which[0]; QUESTION_MOST + 1], 1);
        assert!(asked(starter.as_raw_fd()).1.is_none());
        assert_eq!(open(), 1);
    }

    #[test]
    fn fr49_a_threads_number_is_read_in_the_containers_own_pid_namespace() {
        // A process that makes the namespaces and stays out of the PID namespace, as a container's
        // first process does, with the first process of that one.
        let mut told = [0; 2];
        // SAFETY: `told` has room for both ends.
        assert_eq!(
            unsafe { libc::pipe2(told.as_mut_ptr(), libc::O_CLOEXEC) },
            0
        );
        // SAFETY: the child makes plain calls alone, and ends with this test's process or its signal.
        let first = unsafe { libc::fork() };
        assert!(first >= 0);
        if first == 0 {
            // SAFETY: as above.
            unsafe {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0);
                let mut made =
                    libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS | libc::CLONE_NEWPID)
                        == 0;
                if made {
                    let program = libc::fork();
                    if program == 0 {
                        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0);
                        loop {
                            libc::pause();
                        }
                    }
                    made = program > 0;
                }
                libc::write(told[1], [made as u8].as_ptr().cast(), 1);
                loop {
                    libc::pause();
                }
            }
        }
        let mut made = 0u8;
        // SAFETY: room for the byte asked for, and a process of this test's.
        let pidfd = unsafe {
            assert_eq!(
                libc::read(told[0], std::ptr::from_mut(&mut made).cast(), 1),
                1
            );
            libc::syscall(libc::SYS_pidfd_open, first, 0) as RawFd
        };
        assert!(pidfd >= 0);
        // SAFETY: made just now, and this test's own.
        let process = unsafe { OwnedFd::from_raw_fd(pidfd) };
        let numbers = numbers(&process).unwrap();
        // Joined as for a question: the number its child has is one of that namespace, which has
        // had one process. It ends with it, or with 0 where it could not join.
        // SAFETY: the child makes plain calls alone, and ends.
        let joining = unsafe { libc::fork() };
        if joining == 0 {
            // SAFETY: as above.
            unsafe {
                if !join_all(process.as_raw_fd(), User::this(), &numbers) {
                    libc::_exit(0);
                }
                let inside = libc::fork();
                if inside == 0 {
                    libc::_exit(libc::getpid().min(255));
                }
                let mut status = 0;
                libc::waitpid(inside, &mut status, 0);
                libc::_exit(libc::WEXITSTATUS(status));
            }
        }
        let mut status = 0;
        // SAFETY: the processes and the pipe are this test's own.
        unsafe {
            libc::waitpid(joining, &mut status, 0);
            libc::kill(first, libc::SIGKILL);
            libc::waitpid(first, std::ptr::null_mut(), 0);
            libc::close(told[0]);
            libc::close(told[1]);
        }
        let number = libc::WEXITSTATUS(status);
        if made == 1 {
            assert_eq!(number, 2, "the number is not one of the container's");
        } else {
            eprintln!("not run: this host lets no program make a user namespace");
        }
        // Gone, it has none.
        assert!(super::numbers(&process).is_err());
    }

    const REGISTERS: &str = concat!(
        module_path!(),
        "::fr49_a_guest_thread_is_given_breakpoints_from_inside_the_container"
    );
    /// Set for the program that stands for a guest process.
    const WATCHED: &str = "DSX_TEST_WATCHED";
    /// The file name of that program, a name of its subsystem's.
    const GUESTS: &str = "guests-program";

    /// The arguments that run [`REGISTERS`] alone in this program.
    fn registers_alone() -> [&'static str; 4] {
        // The harness names a test without its crate.
        let name = REGISTERS.split_once("::").unwrap().1;
        [name, "--exact", "--nocapture", "--test-threads=1"]
    }

    /// Makes `to` a copy of the program `from`, for a test to start.
    ///
    /// Another process writes it. The host starts no program that anybody has open to write, and
    /// a process that another test starts just then has, until it runs its own program, every file
    /// that this one has open.
    fn copied(from: &std::path::Path, to: &std::path::Path) {
        let ended = std::process::Command::new("cp")
            .arg("--preserve=mode")
            .args([from, to])
            .status()
            .unwrap();
        assert!(ended.success(), "copying the program: {ended}");
    }

    /// CI runs this as the runner's user, and as the installed service runs: root, for another
    /// user, with the privileges of the service's unit alone.
    #[test]
    fn fr49_a_guest_thread_is_given_breakpoints_from_inside_the_container() {
        if std::env::var_os(WATCHED).is_some() {
            return watched();
        }
        if std::process::id() == 1 {
            return as_the_kernel();
        }
        let own = std::env::current_exe().unwrap();
        let folder = own.with_file_name(format!("contained-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // The kernel's program, and the one of its guest processes beside it.
        let kernel = folder.join("kernel");
        copied(&own, &kernel);
        let guests = folder.join(GUESTS);
        copied(&own, &guests);
        let container = match std::env::var("SUDO_USER") {
            Ok(user) => crate::contain::Container::open_for("dsx-test-registers", &user),
            Err(_) => crate::contain::Container::open("dsx-test-registers"),
        };
        let ended = container
            .and_then(|it| {
                it.guests_run(&guests)?;
                it.start(&kernel, &registers_alone())
            })
            .and_then(|it| it.wait());
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(ended.unwrap(), 0, "the run inside failed");
    }

    /// The program that stands for a guest process: says where its thread and its word are, and
    /// writes the word once it is told to.
    fn watched() {
        let mut word = Box::new(0u64);
        // SAFETY: a plain call.
        let thread = unsafe { libc::gettid() };
        println!(
            "\nwatched {thread} {}",
            std::ptr::from_mut(&mut *word) as u64
        );
        std::io::stdin().read_line(&mut String::new()).unwrap();
        // SAFETY: the word is this function's own.
        unsafe { std::ptr::from_mut(&mut *word).write_volatile(1) };
        std::process::exit(9);
    }

    /// The container's program, which asks the program that started it, as the kernel's does.
    fn as_the_kernel() {
        use crate::debug::{ask, count, watch, Ask};
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::process::ExitStatusExt;
        use std::process::{Command, Stdio};
        if count() == (0, 0) {
            eprintln!("not run: this host lets no program trace another");
            return;
        }
        let program = std::env::current_exe().unwrap();
        let program = program.with_file_name(GUESTS);
        for kept in [true, false] {
            let mut guest = Command::new(&program)
                .args(registers_alone())
                .env(WATCHED, "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let said = BufReader::new(guest.stdout.take().unwrap())
                .lines()
                .map_while(std::result::Result::ok)
                .find_map(|line| {
                    let (thread, word) = line.strip_prefix("watched ")?.split_once(' ')?;
                    Some((thread.parse::<u32>().ok()?, word.parse::<u64>().ok()?))
                });
            let (thread, word) = said.expect("the program did not say where its word is");
            let words = watch(word);
            ask(thread, &Ask::Set(words)).expect("the registers were not taken");
            if !kept {
                ask(thread, &Ask::Set([0; dsx_kernel::spaces::DEBUG_WORDS]))
                    .expect("the registers were not cleared");
            }
            // The kernel's own process is not a guest's.
            let own = ask(std::process::id(), &Ask::Set(words)).unwrap_err();
            assert_eq!(own.raw_os_error(), Some(libc::EPERM));
            guest.stdin.take().unwrap().write_all(b"\n").unwrap();
            let ended = guest.wait().unwrap();
            if kept {
                assert_eq!(ended.signal(), Some(libc::SIGTRAP), "{ended}");
            } else {
                assert_eq!(ended.code(), Some(9), "{ended}");
            }
        }
    }

    #[test]
    fn fr49_each_event_of_the_hosts_dev_says_its_name() {
        let mut buffer = Vec::new();
        for (mask, name) in [
            (libc::IN_CREATE, &b"video3\0\0"[..]),
            (libc::IN_ATTRIB, &b""[..]),
        ] {
            buffer.extend_from_slice(&1i32.to_ne_bytes());
            buffer.extend_from_slice(&mask.to_ne_bytes());
            buffer.extend_from_slice(&0u32.to_ne_bytes());
            buffer.extend_from_slice(&(name.len() as u32).to_ne_bytes());
            buffer.extend_from_slice(name);
        }
        assert_eq!(inotify_names(&buffer), [&b"video3"[..], &b""[..]]);
    }
}
