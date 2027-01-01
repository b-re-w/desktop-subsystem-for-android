//! What Linux says of the memory of the control group this process is in: its use and its
//! limits (`memory.current`, `memory.max`), the host's own (`/proc/meminfo`), and how long its
//! programs stalled for memory (`memory.pressure`), with PSI triggers for the watches.
//!
//! The container puts the kernel's process and every guest process in one group of their own,
//! so the group's figures are theirs together. Where the group does not count memory itself (the
//! host did not give it the memory controller), the nearest group above it that does is read.
//!
//! A trigger is a pressure file the waiter holds open with what it waits for written into it;
//! Linux wakes a `poll` on it (POLLPRI) when that much stall came within the window. One thread
//! waits on every trigger at once.
//!
//! One trigger is the kernel's own ([`super::SHORT`]), on the pressure of all of the host: a guest
//! that rests does not stall itself while the host's other programs want for the memory it keeps.

use super::{Figures, Shortage, Stall, SHORT};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

/// Where the host's control groups are.
const CGROUPS: &str = "/sys/fs/cgroup";
/// The host's pressure of all its programs, where this process's group has no file of its own.
const HOST_PRESSURE: &str = "/proc/pressure/memory";

/// The group of this process, by its line of the unified hierarchy in `lines`.
fn group_of(lines: &str) -> Option<PathBuf> {
    let path = lines
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .trim();
    if !path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return None;
    }
    Some(PathBuf::from(format!("{CGROUPS}{path}")))
}

fn group() -> Option<PathBuf> {
    group_of(&std::fs::read_to_string("/proc/self/cgroup").ok()?)
}

/// A number of a control group file: `max` is none.
fn limit_of(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// A figure of `/proc/meminfo`, in bytes.
fn meminfo_value(meminfo: &str, name: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let rest = line.strip_prefix(name)?.strip_prefix(':')?;
        let kib: u64 = rest.trim().trim_end_matches("kB").trim().parse().ok()?;
        Some(kib * 1024)
    })
}

/// The figures from the host's own and from the group's: `used` and `limit` are the group's, its
/// use and the least limit of it and the groups above it.
fn figures_of(meminfo: &str, used: Option<u64>, limit: Option<u64>) -> Option<Figures> {
    let total = meminfo_value(meminfo, "MemTotal")?;
    let free = meminfo_value(meminfo, "MemFree")?;
    let available = meminfo_value(meminfo, "MemAvailable").unwrap_or(free);
    let room = limit.map(|limit| limit.saturating_sub(used.unwrap_or(0)));
    let within = |figure: u64| room.map_or(figure, |room| figure.min(room));
    Some(Figures {
        total: limit.map_or(total, |limit| total.min(limit)),
        free: within(free),
        available: within(available),
        used: used.unwrap_or(0),
    })
}

pub(super) fn figures() -> Option<Figures> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut used = None;
    let mut limit: Option<u64> = None;
    if let Some(group) = group() {
        let root = Path::new(CGROUPS);
        let mut at = Some(group.as_path());
        while let Some(folder) = at.filter(|folder| folder.starts_with(root) && *folder != root) {
            if used.is_none() {
                used = std::fs::read_to_string(folder.join("memory.current"))
                    .ok()
                    .and_then(|text| limit_of(&text));
            }
            for file in ["memory.max", "memory.high"] {
                if let Some(this) = std::fs::read_to_string(folder.join(file))
                    .ok()
                    .and_then(|text| limit_of(&text))
                {
                    limit = Some(limit.map_or(this, |known| known.min(this)));
                }
            }
            at = folder.parent();
        }
    }
    figures_of(&meminfo, used, limit)
}

pub(super) fn stalls() -> Option<String> {
    group()
        .and_then(|group| std::fs::read_to_string(group.join("memory.pressure")).ok())
        .or_else(|| std::fs::read_to_string(HOST_PRESSURE).ok())
}

/// The socket of the program that started this process's container, which opens pressure
/// files for it ([`super::OPENER`]), where it gave one.
fn opener() -> Option<&'static Mutex<OwnedFd>> {
    static OPENER: OnceLock<Option<Mutex<OwnedFd>>> = OnceLock::new();
    OPENER
        .get_or_init(|| {
            let fd: RawFd = std::env::var(super::OPENER).ok()?.parse().ok()?;
            let mut kind: libc::c_int = 0;
            let mut length = std::mem::size_of_val(&kind) as libc::socklen_t;
            // SAFETY: `kind` is this frame's own and as long as `length` says. A number that is
            // no socket of this process's fails here and is left alone.
            let socket = unsafe {
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_TYPE,
                    std::ptr::from_mut(&mut kind).cast(),
                    &mut length,
                )
            } == 0
                && kind == libc::SOCK_SEQPACKET;
            // The guest's programs this process starts do not get it.
            // SAFETY: plain values on a descriptor checked above.
            if !socket || unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
                return None;
            }
            // SAFETY: given to this process for this alone, by the program that started it.
            Some(Mutex::new(unsafe { OwnedFd::from_raw_fd(fd) }))
        })
        .as_ref()
}

/// The pressure file `which` ([`super::OPEN_GROUP`], [`super::OPEN_HOST`]), as the opener opened
/// it.
fn opened(socket: &Mutex<OwnedFd>, which: u8) -> io::Result<File> {
    given(socket, &[which])
}

/// The device on USB that is `number` on `bus`, as the program that started this process's container opened it
/// ([`super::OPEN_USB`]). Unsupported where no such program gave a socket to ask it over.
pub fn open_usb(bus: u8, number: u8) -> io::Result<File> {
    let socket = opener().ok_or(io::ErrorKind::Unsupported)?;
    given(socket, &[super::OPEN_USB, bus, number])
}

/// The file that the answer to `question` is.
fn given(socket: &Mutex<OwnedFd>, question: &[u8]) -> io::Result<File> {
    let (errno, given) = asked(socket, question, None)?;
    match given {
        Some(file) => Ok(File::from(file)),
        None => Err(io::Error::from_raw_os_error(if errno > 0 {
            errno
        } else {
            libc::EIO
        })),
    }
}

/// Whether the other end of the connected Unix socket `fd` is the host's own service, as the
/// program that started this process's container sees it from outside the container's user
/// namespace ([`super::CHECK_SERVICE`]). `None` where no such program gave a socket to ask it
/// over; `false` where it says no, or cannot be asked.
pub(crate) fn service_at(fd: RawFd) -> Option<bool> {
    let socket = opener()?;
    Some(matches!(
        asked(socket, &[super::CHECK_SERVICE], Some(fd)),
        Ok((0, None))
    ))
}

/// Asks the program that started this process's container `question`, whose first byte says what
/// kind it is ([`super::DEBUG`]), and returns the number it answered. `None` where no such program
/// gave a socket to ask it over.
pub fn ask_starter(question: &[u8]) -> Option<io::Result<u64>> {
    Some(answered(opener()?, question))
}

/// The answer over `socket` to `question`: an error number, or none and a number. One question is
/// answered at a time.
fn answered(socket: &Mutex<OwnedFd>, question: &[u8]) -> io::Result<u64> {
    let socket = socket.lock().unwrap_or_else(PoisonError::into_inner);
    let fd = socket.as_raw_fd();
    // SAFETY: the bytes of `question`, which outlive the call.
    let sent = unsafe {
        libc::send(
            fd,
            question.as_ptr().cast(),
            question.len(),
            libc::MSG_NOSIGNAL,
        )
    };
    if sent < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut answer = [0u8; 12];
    let got = loop {
        // SAFETY: room of the size given, of this frame's own.
        let got = unsafe { libc::recv(fd, answer.as_mut_ptr().cast(), answer.len(), 0) };
        if got >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break got;
        }
    };
    if got < 0 {
        return Err(io::Error::last_os_error());
    }
    let (errno, number) = answer.split_at(4);
    match i32::from_ne_bytes(errno.try_into().expect("four bytes")) {
        _ if got < 4 => Err(io::ErrorKind::UnexpectedEof.into()),
        0 if got == 12 => Ok(u64::from_ne_bytes(number.try_into().expect("eight bytes"))),
        // A starter that does not know the question answers without a number.
        0 => Err(io::ErrorKind::UnexpectedEof.into()),
        errno => Err(io::Error::from_raw_os_error(errno)),
    }
}

/// Asks the opener `question`, whose first byte says which, with the descriptor `give` where there is one, and returns the
/// error number it answered and the descriptor it gave, where it gave one. One question is
/// answered at a time.
fn asked(
    socket: &Mutex<OwnedFd>,
    question: &[u8],
    give: Option<RawFd>,
) -> io::Result<(i32, Option<OwnedFd>)> {
    let socket = socket.lock().unwrap_or_else(PoisonError::into_inner);
    let fd = socket.as_raw_fd();
    let mut asking = libc::iovec {
        // The call only reads it.
        iov_base: question.as_ptr().cast_mut().cast(),
        iov_len: question.len(),
    };
    let length = question.len() as isize;
    let mut giving = [0u64; 4];
    // SAFETY: a zeroed header is valid; its pointers are set below to this frame's own.
    let mut question: libc::msghdr = unsafe { std::mem::zeroed() };
    question.msg_iov = &mut asking;
    question.msg_iovlen = 1;
    if let Some(give) = give {
        question.msg_control = giving.as_mut_ptr().cast();
        // SAFETY: plain arithmetic of the header's size.
        question.msg_controllen =
            unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) } as _;
        // SAFETY: the control buffer is this frame's own and has room for one descriptor.
        unsafe {
            let header = libc::CMSG_FIRSTHDR(&question);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<RawFd>(), give);
        }
    }
    // SAFETY: every pointer of `question` is to this frame's own, as long as it says.
    if unsafe { libc::sendmsg(fd, &question, libc::MSG_NOSIGNAL) } != length {
        return Err(io::Error::last_os_error());
    }
    let mut errno: i32 = 0;
    let mut part = libc::iovec {
        iov_base: std::ptr::from_mut(&mut errno).cast(),
        iov_len: std::mem::size_of::<i32>(),
    };
    // Room for one descriptor's control message, aligned as one.
    let mut control = [0u64; 4];
    // SAFETY: a zeroed header is valid; its pointers are set below to this frame's own.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut part;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = std::mem::size_of_val(&control) as _;
    let got = loop {
        // SAFETY: every pointer of `message` is to this frame's own, as long as it says.
        let got = unsafe { libc::recvmsg(fd, &mut message, libc::MSG_CMSG_CLOEXEC) };
        if got >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break got;
        }
    };
    if got < 0 {
        return Err(io::Error::last_os_error());
    }
    if got != std::mem::size_of::<i32>() as isize {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    // SAFETY: the header the call filled, with its control buffer this frame's own.
    let header = unsafe { libc::CMSG_FIRSTHDR(&message) };
    // SAFETY: as above; the data of a message of rights is one descriptor here.
    let given = (!header.is_null()
        && unsafe { (*header).cmsg_level == libc::SOL_SOCKET }
        && unsafe { (*header).cmsg_type == libc::SCM_RIGHTS })
    .then(|| unsafe { std::ptr::read_unaligned(libc::CMSG_DATA(header).cast::<RawFd>()) });
    // SAFETY: the descriptor the message gave this process, which nothing else holds.
    let given = given.map(|file| unsafe { OwnedFd::from_raw_fd(file) });
    Ok((errno, given))
}

/// When the host's memory is short enough for the kernel to be told: as Android's low memory killer
/// has it for its first step, over a window that Linux lets every program have.
const SHORT_OF_MEMORY: Stall = Stall {
    full: false,
    stall: 140_000,
    window: 2_000_000,
};

/// Opens a pressure file with `stall` written into it: the first of `which` ([`super::OPEN_GROUP`],
/// [`super::OPEN_HOST`]) that there is.
/// The program that started the container opens them, where it gave a socket for it, so the
/// window is the one asked for. Where it gave none, this program opens them, and a window
/// Linux refuses to a program without privilege is made one it allows.
fn trigger(stall: Stall, which: [u8; 2]) -> io::Result<File> {
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    if let Some(socket) = opener() {
        for which in which {
            match opened(socket, which) {
                Ok(mut file) => match file.write_all(stall.text().as_bytes()) {
                    Ok(()) => return Ok(file),
                    Err(error) => last = error,
                },
                Err(error) => last = error,
            }
        }
        return match last.raw_os_error() {
            Some(libc::ENOENT | libc::EACCES | libc::EPERM) => {
                Err(io::ErrorKind::Unsupported.into())
            }
            _ => Err(last),
        };
    }
    let files = which.into_iter().filter_map(|which| match which {
        super::OPEN_HOST => Some(PathBuf::from(HOST_PRESSURE)),
        _ => group().map(|group| group.join("memory.pressure")),
    });
    for path in files {
        for asked in [stall, stall.unprivileged()] {
            let opened = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(&path);
            let mut file = match opened {
                Ok(file) => file,
                Err(error) => {
                    last = error;
                    break;
                }
            };
            match file.write_all(asked.text().as_bytes()) {
                Ok(()) => return Ok(file),
                // A window that is not whole seconds by two is refused to a program without
                // privilege: the next try asks for one that is.
                Err(error) if error.raw_os_error() == Some(libc::EINVAL) => last = error,
                Err(error) => {
                    last = error;
                    break;
                }
            }
        }
    }
    // A host without pressure files, or one that does not let this program watch them, tells
    // the guest's programs what a kernel without pressure stall information would.
    match last.raw_os_error() {
        Some(libc::ENOENT | libc::EACCES | libc::EPERM) => Err(io::ErrorKind::Unsupported.into()),
        _ => Err(last),
    }
}

/// What the waiter's epoll carries for each file: the watch and the descriptor, so the waiter
/// arms it again after it fired.
fn tag(watch: u64, fd: RawFd) -> u64 {
    (watch << 32) | u64::from(fd as u32)
}

fn untag(data: u64) -> (u64, RawFd) {
    (data >> 32, (data & 0xffff_ffff) as u32 as RawFd)
}

/// The tag of the waiter's own wake-up.
const STOP: u64 = u64::MAX;

fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn arm(epoll: RawFd, operation: libc::c_int, fd: RawFd, data: u64) -> io::Result<()> {
    let mut event = libc::epoll_event {
        events: (libc::EPOLLPRI | libc::EPOLLONESHOT) as u32,
        u64: data,
    };
    // SAFETY: plain values and an event of this frame's own.
    checked(unsafe { libc::epoll_ctl(epoll, operation, fd, &mut event) }).map(drop)
}

/// The thread that waits on every trigger.
struct Waiter {
    epoll: Arc<OwnedFd>,
    wake: Arc<OwnedFd>,
    thread: Option<JoinHandle<()>>,
}

impl Waiter {
    fn new(fired: Arc<dyn Fn(u64) + Send + Sync>) -> io::Result<Self> {
        // SAFETY: plain calls that make new descriptors of this process's own.
        let epoll = Arc::new(unsafe {
            OwnedFd::from_raw_fd(checked(libc::epoll_create1(libc::EPOLL_CLOEXEC))?)
        });
        // SAFETY: as above.
        let wake = Arc::new(unsafe {
            OwnedFd::from_raw_fd(checked(libc::eventfd(
                0,
                libc::EFD_CLOEXEC | libc::EFD_NONBLOCK,
            ))?)
        });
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
            .name("memory pressure".into())
            .spawn({
                let epoll = Arc::clone(&epoll);
                move || wait(&epoll, &fired)
            })?;
        Ok(Self {
            epoll,
            wake,
            thread: Some(thread),
        })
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

/// Waits for the triggers until told to stop.
fn wait(epoll: &OwnedFd, fired: &Arc<dyn Fn(u64) + Send + Sync>) {
    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 16];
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
            let (flags, data) = (event.events, event.u64);
            if data == STOP {
                return;
            }
            let (watch, fd) = untag(data);
            if flags & (libc::EPOLLERR | libc::EPOLLHUP) as u32 != 0 {
                // The group went: the watch never fires again, and is not armed again.
                continue;
            }
            fired(watch);
            // A descriptor closed meanwhile is gone from the epoll, and this fails.
            let _ = arm(epoll.as_raw_fd(), libc::EPOLL_CTL_MOD, fd, data);
        }
    }
}

pub(super) struct Watches {
    fired: Arc<dyn Fn(u64) + Send + Sync>,
    state: Mutex<(Option<Waiter>, HashMap<u64, File>)>,
}

impl Watches {
    pub(super) fn new(fired: Box<dyn Fn(u64) + Send + Sync>) -> Self {
        let shortage = Mutex::new(Shortage::default());
        let watches = Self {
            fired: Arc::new(move |watch| {
                let mut shortage = shortage.lock().unwrap_or_else(PoisonError::into_inner);
                if watch != SHORT || shortage.told(Instant::now()) {
                    fired(watch);
                }
            }),
            state: Mutex::new((None, HashMap::new())),
        };
        let which = [super::OPEN_HOST, super::OPEN_GROUP];
        let own = trigger(SHORT_OF_MEMORY, which).and_then(|file| watches.watch(SHORT, file));
        if let Err(error) = own {
            eprintln!("the kernel is not told when the host's memory runs short: {error}");
        }
        watches
    }

    pub(super) fn add(&self, watch: u64, stall: Stall) -> io::Result<()> {
        if watch >> 32 != 0 {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        self.watch(
            watch,
            trigger(stall, [super::OPEN_GROUP, super::OPEN_HOST])?,
        )
    }

    /// Has the waiter wait on `file`, whose trigger is written, for `watch`.
    fn watch(&self, watch: u64, file: File) -> io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (waiter, files) = &mut *state;
        if waiter.is_none() {
            *waiter = Some(Waiter::new(Arc::clone(&self.fired))?);
        }
        let epoll = waiter
            .as_ref()
            .map_or(-1, |waiter| waiter.epoll.as_raw_fd());
        arm(
            epoll,
            libc::EPOLL_CTL_ADD,
            file.as_raw_fd(),
            tag(watch, file.as_raw_fd()),
        )?;
        files.insert(watch, file);
        Ok(())
    }

    pub(super) fn remove(&self, watch: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (waiter, files) = &mut *state;
        if let (Some(waiter), Some(file)) = (waiter.as_ref(), files.remove(&watch)) {
            // SAFETY: plain values; the descriptor is open until `file` drops below.
            unsafe {
                libc::epoll_ctl(
                    waiter.epoll.as_raw_fd(),
                    libc::EPOLL_CTL_DEL,
                    file.as_raw_fd(),
                    std::ptr::null_mut(),
                )
            };
        }
        // The waiter is not wanted while nobody watches.
        if files.is_empty() {
            *waiter = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       16000000 kB\nMemFree:         2000000 kB\n\
                           MemAvailable:    9000000 kB\nBuffers:          100 kB\n";

    #[test]
    fn fr49_the_guest_is_told_the_hosts_memory_where_nothing_limits_it() {
        let figures = figures_of(MEMINFO, Some(3_000_000_000), None).unwrap();
        assert_eq!(figures.total, 16_000_000 * 1024);
        assert_eq!(figures.free, 2_000_000 * 1024);
        assert_eq!(figures.available, 9_000_000 * 1024);
        assert_eq!(figures.used, 3_000_000_000);
    }

    #[test]
    fn fr49_a_limit_the_user_set_bounds_what_the_guest_is_told() {
        let limit = 4_000_000_000;
        let figures = figures_of(MEMINFO, Some(3_000_000_000), Some(limit)).unwrap();
        assert_eq!(figures.total, limit);
        assert_eq!(figures.available, 1_000_000_000);
        assert_eq!(figures.free, 1_000_000_000);
    }

    #[test]
    fn fr49_the_group_is_read_from_the_unified_hierarchy() {
        assert_eq!(
            group_of("0::/user.slice/dsx.scope/guest\n"),
            Some(PathBuf::from("/sys/fs/cgroup/user.slice/dsx.scope/guest"))
        );
        assert_eq!(group_of("1:name=systemd:/\n"), None);
        assert_eq!(limit_of("max\n"), None);
        assert_eq!(limit_of("1073741824\n"), Some(1 << 30));
        assert_eq!(untag(tag(7, 12)), (7, 12));
    }

    #[test]
    fn nfr2_the_kernels_own_trigger_is_one_linux_takes_from_every_program() {
        assert_eq!(SHORT_OF_MEMORY.unprivileged(), SHORT_OF_MEMORY);
        assert_eq!(untag(tag(SHORT, 12)), (SHORT, 12));
        assert_ne!(tag(SHORT, 12), STOP);
    }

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
    fn fr49_the_kernel_asks_its_starter_who_the_service_is_with_the_connection() {
        let (kernel, starter) = pair(libc::SOCK_SEQPACKET);
        let (connection, _service) = pair(libc::SOCK_STREAM);
        let answering = std::thread::spawn(move || {
            let mut which = 0u8;
            let mut part = libc::iovec {
                iov_base: std::ptr::from_mut(&mut which).cast(),
                iov_len: 1,
            };
            let mut control = [0u64; 4];
            // SAFETY: a zeroed header is valid; its pointers are this frame's own.
            let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
            message.msg_iov = &mut part;
            message.msg_iovlen = 1;
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = std::mem::size_of_val(&control) as _;
            // SAFETY: as above.
            let got = unsafe { libc::recvmsg(starter.as_raw_fd(), &mut message, 0) };
            assert_eq!(got, 1);
            // SAFETY: the header the call filled.
            let header = unsafe { libc::CMSG_FIRSTHDR(&message) };
            assert!(
                !header.is_null(),
                "the connection did not come with the question"
            );
            // SAFETY: a message of rights with one descriptor.
            let given = unsafe {
                assert_eq!((*header).cmsg_type, libc::SCM_RIGHTS);
                OwnedFd::from_raw_fd(std::ptr::read_unaligned(
                    libc::CMSG_DATA(header).cast::<RawFd>(),
                ))
            };
            drop(given);
            // The starter's word: the service.
            let errno = 0i32;
            // SAFETY: four bytes of this frame's own.
            let sent =
                unsafe { libc::send(starter.as_raw_fd(), std::ptr::from_ref(&errno).cast(), 4, 0) };
            assert_eq!(sent, 4);
            which
        });
        let opener = Mutex::new(kernel);
        let (errno, given) = asked(
            &opener,
            &[super::super::CHECK_SERVICE],
            Some(connection.as_raw_fd()),
        )
        .unwrap();
        assert_eq!((errno, given.is_none()), (0, true));
        assert_eq!(answering.join().unwrap(), super::super::CHECK_SERVICE);
    }
}
