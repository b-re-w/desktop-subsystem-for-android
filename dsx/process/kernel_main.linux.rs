//! What the kernel's process does Linux's way: the devices' names, and the signal that asks for
//! the guest's memory.
//!
//! `--guest-name` is what the log and the camera's prompts call the guest, `--product-name` the
//! name the camera portal shows, `--sound-name` the name the guest's sound has in the desktop's
//! mixer, and `--sound-identity` the desktop entry id the mixer and the portals know this program
//! by. Each app's sound plays as that app there, under the desktop entry `--app-prefix` and its
//! package name: `--app-audio` is the Unix socket of the host's service that says which app each
//! output plays and takes the volumes the user sets, and `--app-programs` the icon theme folder
//! the apps' icons are in. `--sensor-buffers` is the Unix socket of the host's service that lends
//! the sensors' IIO buffers. `--listening-ports` is the Unix socket of the host's service that is
//! told where the guest's programs listen for connections.
//!
//! Whoever measures the guest's memory sends this process `SIGUSR1`.

use crate::contain::Container;
use crate::devices::Names;
use std::ffi::OsString;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::Path;

/// The options that name what the devices show.
pub const NAME_OPTIONS: &[&str] = &[
    "--guest-name",
    "--product-name",
    "--sound-name",
    "--sound-identity",
    "--app-prefix",
    "--app-audio",
    "--listening-ports",
    "--kernel-memory",
    "--app-programs",
    "--sensor-buffers",
];

/// How the usage line writes them.
pub const NAME_USAGE: &str = "[--guest-name <name>] [--product-name <name>] \
                              [--sound-name <name>] [--sound-identity <id>] \
                              [--app-prefix <id>] [--app-audio <socket>] \
                              [--listening-ports <socket>] [--kernel-memory <socket>] \
                              [--app-programs <folder>] [--sensor-buffers <socket>]";

/// The signal that asks for the guest's memory.
const ASKED: libc::c_int = libc::SIGUSR1;

/// No child of this program answers anything.
pub fn child_answer(_given: &[OsString]) -> Option<String> {
    None
}

/// The bytes of a page of the guest's memory, which each change of a guest process's memory is
/// made of.
const GUEST_PAGE: i64 = dsx_memory::PAGE as i64;

/// Why this host cannot run a guest's processes, as each is a process of the host itself: `page`
/// is how many bytes a page of the host's memory has, `keys_off` whether a process's keys for
/// signing pointers can be turned off, and `sealed` whether the host lets no program move the
/// pages its kernel puts in it ([`sealed`]). `None` when it can.
fn refused(page: i64, keys_off: bool, sealed: bool) -> Option<String> {
    if page != GUEST_PAGE {
        return Some(format!(
            "this computer's kernel uses memory pages of {} KiB, and the guest's programs need \
             pages of 4 KiB: start the computer with a kernel built for 4 KiB pages (on a \
             Raspberry Pi 5, the line kernel=kernel8.img in config.txt does)",
            page / 1024
        ));
    }
    if !keys_off {
        return Some(
            "this computer's kernel does not let a program turn pointer authentication off, \
             which the guest's processes need: Linux 5.13 or later does"
                .to_owned(),
        );
    }
    if sealed {
        return Some(
            "this computer's kernel seals the pages it puts in every program ([vdso] and \
             [vvar]), and the guest's processes need their addresses: start the computer with a \
             kernel built without CONFIG_MSEAL_SYSTEM_MAPPINGS"
                .to_owned(),
        );
    }
    None
}

/// Whether the host's kernel sealed the pages of its own that `maps`, a process's
/// `/proc/<pid>/smaps`, shows. A guest's program may have anything at their addresses, and a
/// sealed mapping can be neither moved nor replaced.
fn sealed(maps: &str) -> bool {
    let mut kernels = false;
    for line in maps.lines() {
        let mut words = line.split_ascii_whitespace();
        let first = words.next().unwrap_or_default();
        if !first.ends_with(':') {
            // The line a mapping begins with ends with its name.
            let name = words.last().unwrap_or_default();
            kernels = name == "[vdso]" || name.starts_with("[vvar");
        } else if kernels && first == "VmFlags:" && words.any(|flag| flag == "sl") {
            return true;
        }
    }
    false
}

/// Whether the keys for signing pointers can be turned off: an x86-64 processor has none.
#[cfg(target_arch = "x86_64")]
fn keys_off() -> bool {
    true
}
#[cfg(target_arch = "aarch64")]
use crate::keys::can_be_off as keys_off;

/// Ends the process here, with the reason, on a host that cannot run a guest's processes, and
/// keeps the signal that asks for the memory from every thread: it is read from a descriptor
/// ([`tell_memory_when_asked`]), and each thread made after this keeps it blocked too.
pub fn prepare() {
    crate::stand_where::begin();
    if let Err(why) = crate::contain::host::asks::begin() {
        eprintln!("the guest has no sockets on the host's network: {why}");
    }
    // SAFETY: a plain question.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let maps = std::fs::read_to_string("/proc/self/smaps").unwrap_or_default();
    if let Some(why) = refused(page, keys_off(), sealed(&maps)) {
        eprintln!("{why}");
        std::process::exit(crate::orders::code::NOT_RUN.into());
    }
    // SAFETY: the set is this frame's, and only this thread's mask changes.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, ASKED);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

/// What connects to the host's service at a place, in the protocol's frames.
pub fn service_connector(_names: &Names) -> crate::devices::ConnectService {
    std::sync::Arc::new(crate::devices::connect_service)
}

/// The names before any option.
pub fn names() -> Names {
    Names::default()
}

/// Takes `value` for the name `option` sets. `None` when it is no such value.
pub fn name_option(names: &mut Names, option: &str, value: OsString) -> Option<()> {
    match option {
        "--app-programs" => {
            names.app_programs = Some(std::path::absolute(value).ok()?);
            return Some(());
        }
        "--sensor-buffers" => {
            names.sensor_buffers = Some(std::path::absolute(value).ok()?);
            return Some(());
        }
        _ => {}
    }
    let value = value.into_string().ok().filter(|value| !value.is_empty())?;
    match option {
        "--guest-name" => names.guest = value,
        "--product-name" => names.product = value,
        "--sound-name" => names.sound = value,
        "--sound-identity" => names.sound_identity = value,
        "--app-prefix" => names.app_prefix = value,
        "--listening-ports" => names.listening_ports = Some(value),
        "--kernel-memory" => names.kernel_memory = Some(value),
        _ => names.app_audio = Some(value),
    }
    Some(())
}

/// What the kernel's process is told of the ends of guest processes from outside: nothing.
pub fn hear_of_ends(
    _by: Option<&str>,
    _guests: &'static crate::guests::Guests,
) -> Result<(), String> {
    Err("none of the kernel's code runs in a guest process on this host".into())
}

/// Nothing says of them, and nothing has to be found out.
pub fn find_whether_ends_are_told(_names: &mut Names, _program: &Path) {}

/// It cannot.
pub fn hears_ends(_names: &Names) -> bool {
    false
}

/// Nobody says of them.
pub fn told_of_ends(_names: &Names) -> Option<String> {
    None
}

/// Nobody says which programs the guest's processes run from: all run from the one.
pub fn guest_programs(_names: &Names) -> Option<&str> {
    None
}

/// The options that give the same names to the run in the container.
pub fn name_arguments(names: &Names) -> Vec<String> {
    let mut given = Vec::new();
    for (option, name) in [
        ("--guest-name", &names.guest),
        ("--product-name", &names.product),
        ("--sound-name", &names.sound),
        ("--sound-identity", &names.sound_identity),
        ("--app-prefix", &names.app_prefix),
    ] {
        given.extend([option.to_owned(), name.clone()]);
    }
    if let Some(place) = &names.app_audio {
        given.extend(["--app-audio".to_owned(), place.clone()]);
    }
    if let Some(place) = &names.listening_ports {
        given.extend(["--listening-ports".to_owned(), place.clone()]);
    }
    if let Some(place) = &names.kernel_memory {
        given.extend(["--kernel-memory".to_owned(), place.clone()]);
    }
    for (option, path) in [
        ("--app-programs", &names.app_programs),
        ("--sensor-buffers", &names.sensor_buffers),
    ] {
        if let Some(path) = path {
            given.extend([option.to_owned(), path.to_string_lossy().into_owned()]);
        }
    }
    given
}

/// Whether programs in the container see files of its own, so that each of the host's is shown
/// there: a mount namespace.
pub const OWN_FILES: bool = true;

/// The folder of the container for the kernel's memory, where a device's driver uses it.
pub const KERNEL_MEMORY: Option<&str> = Some(crate::contain::KERNEL_MEMORY);

/// The folder the devices read in the container: the apps' icons. The services' sockets are
/// the container's own to show ([`Container`]).
pub fn read_by_devices(names: &Names) -> Option<&Path> {
    names.app_programs.as_deref()
}

/// Runs `run`: nothing outside the container answers for it.
pub fn while_inside(
    _container: &Container,
    _localhost: bool,
    _ends: Option<&Path>,
    run: impl FnOnce() -> std::io::Result<u32>,
) -> std::io::Result<u32> {
    run()
}

/// Lets the container's programs connect to the host's programs at `places`.
pub fn let_connect(container: &Container, places: &[&str]) -> std::io::Result<()> {
    // The first process of a container on the host's network hears of the sockets made inside by a listener
    // otherwise, below which no guest thread may have one.
    if dsx_syscall::hand::possible().is_ok() {
        container.asks_for_sockets();
    }
    (places.iter()).try_for_each(|place| container.admit_connecting(Path::new(place)))
}

/// The container has the host itself keep the guest's connections and datagrams from the host's own
/// services. The programs of the host's kernel that do it do not see an echo request, which this
/// process keeps there.
pub fn keeps() -> Option<dsx_kernel::guard::Keeps> {
    crate::contain::contained().then_some(dsx_kernel::guard::Keeps::Echoes(
        dsx_kernel::networks::own_addresses,
    ))
}

/// This process makes the listeners at localhost: the host has its programs reach the container's.
pub fn opens() -> std::sync::Arc<dyn dsx_kernel::localhost::Opens> {
    std::sync::Arc::new(dsx_kernel::localhost::Own)
}

/// Calls `tell` whenever this process is sent `SIGUSR1`. The signal is read from a descriptor by
/// the loop that carries the guest's connections: no thread waits for it alone.
pub fn tell_memory_when_asked(tell: Box<dyn Fn() + Send>) {
    // SAFETY: the set is this frame's; the call makes a descriptor of this process's, or fails.
    let fd = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, ASKED);
        libc::signalfd(-1, &set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK)
    };
    if fd < 0 {
        eprintln!(
            "the memory of the guest cannot be asked for: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    // SAFETY: made just now, and this function's own.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let heard = dsx_kernel::links::hear(fd, move |fd: RawFd| {
        // SAFETY: a zeroed record is valid, and the read writes no more than its size.
        let mut info: libc::signalfd_siginfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&info);
        // SAFETY: as above; the descriptor waits for nothing.
        while unsafe { libc::read(fd, std::ptr::from_mut(&mut info).cast(), size) } == size as isize
        {
            tell();
        }
        true
    });
    match heard {
        // It is heard for as long as the process lasts.
        Ok(hearing) => std::mem::forget(hearing),
        Err(why) => eprintln!("the memory of the guest cannot be asked for: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_a_host_that_cannot_run_a_guests_processes_is_refused_at_the_start_with_the_reason() {
        assert_eq!(refused(4096, true, false), None);
        for (page, shown) in [(16 << 10, "of 16 KiB"), (64 << 10, "of 64 KiB")] {
            let why =
                refused(page, true, false).expect("the guest's pages cannot be told apart there");
            assert!(
                why.contains(shown) && why.contains("kernel=kernel8.img"),
                "{why}"
            );
        }
        let why = refused(4096, false, false).expect("a fork could not go on there");
        assert!(why.contains("5.13"), "{why}");
        let why = refused(4096, true, true).expect("a program could not be placed there");
        assert!(why.contains("CONFIG_MSEAL_SYSTEM_MAPPINGS"), "{why}");
    }

    #[test]
    fn fr49_only_a_seal_on_the_hosts_own_pages_counts() {
        let maps = |vvar: &str, heap: &str| {
            format!(
                "55d0c000-55d2d000 rw-p 00000000 00:00 0                  [heap]\n\
                 Size:                132 kB\n\
                 VmFlags: rd wr mr mw me ac{heap}\n\
                 7ffc1000-7ffc5000 r--p 00000000 00:00 0                  [vvar]\n\
                 VmFlags: rd mr pf io de dd{vvar}\n\
                 7ffc7000-7ffc9000 r-xp 00000000 00:00 0                  [vdso]\n\
                 VmFlags: rd ex mr mw me de\n"
            )
        };
        assert!(!sealed(&maps("", "")));
        assert!(sealed(&maps(" sl", "")));
        // A program's own seal is its own matter.
        assert!(!sealed(&maps("", " sl")));
    }
}
