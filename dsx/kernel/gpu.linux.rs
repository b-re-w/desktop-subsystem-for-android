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

/// The nodes of NVIDIA's driver under `/dev`, with the access `/dev` gives.
pub(super) fn others() -> Vec<(String, u32)> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    let mut found = Vec::new();
    for (folder, before) in [("/dev", ""), ("/dev/nvidia-caps", "nvidia-caps/")] {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = format!("{before}{}", entry.file_name().to_string_lossy());
            if crate::nvidia::number(&name).is_none() {
                continue;
            }
            // The container shows each as a file of its own, so the entry's kind is asked for.
            if let Ok(meta) = std::fs::metadata(entry.path()) {
                if meta.file_type().is_char_device() {
                    found.push((name, meta.permissions().mode() & 0o777));
                }
            }
        }
    }
    found.sort_unstable();
    found
}

pub(super) fn open_other(name: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_CLOEXEC)
        .open(format!("/dev/{name}"))
        // A node a program may only read, as those of a divided GPU's parts are.
        .or_else(|error| match error.raw_os_error() {
            Some(libc::EACCES) => OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_CLOEXEC)
                .open(format!("/dev/{name}")),
            _ => Err(error),
        })
}

/// What NVIDIA's driver says of itself.
const NVIDIA: &str = "/proc/driver/nvidia";

/// Its files that its libraries and tools read, by their paths under [`NVIDIA`].
pub(super) fn notes() -> Vec<(String, String)> {
    let mut names = vec!["version".to_owned(), "params".to_owned()];
    if let Ok(gpus) = std::fs::read_dir(format!("{NVIDIA}/gpus")) {
        let mut gpus: Vec<String> = gpus
            .flatten()
            .map(|gpu| format!("gpus/{}/information", gpu.file_name().to_string_lossy()))
            .collect();
        gpus.sort_unstable();
        names.extend(gpus);
    }
    let caps = [
        "capabilities/mig/config",
        "capabilities/mig/monitor",
        "capabilities/fabric-imex-mgmt",
    ];
    names.extend(caps.map(str::to_owned));
    names
        .into_iter()
        .filter_map(|name| {
            let text = std::fs::read_to_string(format!("{NVIDIA}/{name}")).ok()?;
            Some((name, text))
        })
        .collect()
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

/// `length` bytes of the file from `offset` on, mapped in this process.
pub(super) fn window(file: &File, offset: u64, length: u64, write: bool) -> io::Result<*mut u8> {
    let access = libc::PROT_READ | if write { libc::PROT_WRITE } else { 0 };
    // SAFETY: a new mapping where the host's kernel finds room, of an open descriptor.
    let at = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            length as usize,
            access,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            offset as libc::off_t,
        )
    };
    if at == libc::MAP_FAILED {
        Err(io::Error::last_os_error())
    } else {
        Ok(at.cast())
    }
}

/// Takes away what [`window`] mapped.
///
/// # Safety
///
/// `at` is what [`window`] returned for `length` bytes, and nothing uses it any more.
pub(super) unsafe fn close_window(at: *mut u8, length: u64) {
    // SAFETY: the caller's contract.
    unsafe { libc::munmap(at.cast(), length as usize) };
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

/// `struct drm_version`, which DRM_IOCTL_VERSION fills.
#[repr(C)]
struct Version {
    major: i32,
    minor: i32,
    patch: i32,
    name_len: usize,
    name: *mut u8,
    date_len: usize,
    date: *mut u8,
    desc_len: usize,
    desc: *mut u8,
}

/// DRM_IOCTL_VERSION: `DRM_IOWR(0x00, struct drm_version)`.
const DRM_IOCTL_VERSION: u32 = 0xc040_6400;

/// The name of the driver of the render node `file`, as DRM_IOCTL_VERSION says it.
pub(super) fn driver(file: &File) -> Option<String> {
    let mut name = [0u8; 64];
    let mut version = Version {
        major: 0,
        minor: 0,
        patch: 0,
        name_len: name.len(),
        name: name.as_mut_ptr(),
        date_len: 0,
        date: std::ptr::null_mut(),
        desc_len: 0,
        desc: std::ptr::null_mut(),
    };
    // SAFETY: the structure is the request's own, and its name has room for `name_len` bytes.
    let done = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            DRM_IOCTL_VERSION as libc::Ioctl,
            std::ptr::from_mut(&mut version),
        )
    };
    if done < 0 {
        return None;
    }
    let len = version.name_len.min(name.len());
    String::from_utf8(name[..len].to_vec()).ok()
}

pub(super) fn eventfd() -> io::Result<File> {
    // SAFETY: a plain call that makes a new descriptor of this process's own.
    let fd = checked(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })?;
    // SAFETY: made just now, and this function's own.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Whether `file` is a sync file or a dmabuf, which the host's kernel names so in
/// `/proc/self/fd`.
pub(super) fn is_shared(file: &File) -> bool {
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).is_ok_and(|target| {
        let target = target.to_string_lossy();
        target == "anon_inode:sync_file" || target.starts_with("/dmabuf:")
    })
}

/// The files of a device that libdrm reads for its ids (`drmGetDevice2`).
const ATTRIBUTES: &[&str] = &[
    "vendor",
    "device",
    "subsystem_vendor",
    "subsystem_device",
    "revision",
    "class",
];

/// A value that fits on one line of the facts and in a file of the guest's.
fn one_line(value: &str) -> bool {
    !value.is_empty() && value.len() <= 200 && !value.chars().any(char::is_control)
}

/// The name of the bus or class a device folder of `/sys/devices` is on.
fn subsystem(folder: &std::path::Path) -> Option<String> {
    let link = std::fs::read_link(folder.join("subsystem")).ok()?;
    let name = link.file_name()?.to_str()?.to_owned();
    (one_line(&name) && !name.contains(' ')).then_some(name)
}

pub(super) fn facts(minor: u32) -> io::Result<String> {
    use std::fmt::Write;
    let device = std::fs::canonicalize(format!("/sys/dev/char/226:{minor}/device"))?;
    let mut levels = vec![device.clone()];
    // A virtio GPU's ids are its PCI device's, the folder above it, where libdrm reads them.
    if subsystem(&device).as_deref() == Some("virtio") {
        if let Some(parent) = device.parent().filter(|parent| subsystem(parent).is_some()) {
            levels.insert(0, parent.to_path_buf());
        }
    }
    let mut text = String::new();
    for level in &levels {
        let name = level.file_name().and_then(|name| name.to_str());
        let (Some(kind), Some(name)) = (subsystem(level), name) else {
            continue;
        };
        if !one_line(name) || name.contains(' ') {
            continue;
        }
        let _ = writeln!(text, "device {kind} {name}");
        for attribute in ATTRIBUTES {
            if let Ok(value) = std::fs::read_to_string(level.join(attribute)) {
                let value = value.trim();
                if one_line(value) {
                    let _ = writeln!(text, "attr {attribute} {value}");
                }
            }
        }
        if let Ok(uevent) = std::fs::read_to_string(level.join("uevent")) {
            for line in uevent
                .lines()
                .filter(|line| line.contains('=') && one_line(line))
            {
                let _ = writeln!(text, "event {line}");
            }
        }
    }
    if text.is_empty() {
        return Err(io::Error::from_raw_os_error(libc::ENODEV));
    }
    Ok(text)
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
    pub(super) fn new(fired: Box<dyn Fn(u64, u32) + Send + Sync>) -> io::Result<Self> {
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

fn wait(epoll: &OwnedFd, fired: &(dyn Fn(u64, u32) + Send + Sync)) {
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
            fired(object, event.events);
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
    fn fr49_a_device_line_holds_no_control_character() {
        assert!(one_line("PCI_SLOT_NAME=0000:03:00.0"));
        assert!(!one_line("a\nb"));
        assert!(!one_line(""));
        // DRM_IOCTL_VERSION's size is struct drm_version's.
        assert_eq!(std::mem::size_of::<Version>(), 64);
        assert_eq!(DRM_IOCTL_VERSION >> 16 & 0x3fff, 64);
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
