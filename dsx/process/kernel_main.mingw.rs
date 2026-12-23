//! What the kernel's process does Windows' way: the devices' names, the container's signing, and
//! the event that asks for the guest's memory.
//!
//! `--guest-name` is what the log calls the guest, `--sound-name` the name the guest's sound has
//! in the host's volume mixer, and `--sound-identity` what that line's identity is made from.
//! Each app's sound plays as that app there: `--app-audio` is the pipe of the host's service that
//! says which app each output plays and the icon its line shows, and takes the volumes the user
//! sets.
//!
//! Whoever measures the guest's memory sets the event `Local\dsx-kernel-memory-<process id>`.
//! `--memory-views` is the pipe of the host's service that asks, when the user's memory is
//! counted, where this process and the guest's processes show memory they share
//! ([`answer_memory_views`]). `--listening-ports` is the pipe of the host's service that is told
//! where the guest's programs listen for connections.

use crate::contain::Container;
use crate::devices::{self, Names};
use std::ffi::OsString;
use std::path::Path;

/// The options that name what the devices show.
pub const NAME_OPTIONS: &[&str] = &[
    "--guest-name",
    "--sound-name",
    "--sound-identity",
    "--app-audio",
    "--listening-ports",
    "--memory-views",
];

/// How the usage line writes them.
pub const NAME_USAGE: &str = "[--guest-name <name>] [--sound-name <name>] \
                              [--sound-identity <text>] [--app-audio <place>] \
                              [--listening-ports <place>] \
                              [--memory-views <place>]";

/// The video decoders and the cameras ask a child of this program what this computer has.
pub fn child_answer(given: &[OsString]) -> Option<String> {
    devices::child_answer(given)
}

/// Nothing to set before the process's threads.
pub fn prepare() {}

/// A connection to the host's service at `place`, in the protocol's frames.
pub fn connect_service(place: &str) -> std::io::Result<Box<dyn dsx_transport::Connection>> {
    crate::service_pipe::connect(place)
}

/// The names before any option.
pub fn names() -> Names {
    Names {
        guest: "the guest".to_owned(),
        sound: "Guest".to_owned(),
        sound_identity: "dsx".to_owned(),
        app_audio: None,
        listening_ports: None,
        memory_views: None,
    }
}

/// Takes `value` for the name `option` sets. `None` when it is no such value.
pub fn name_option(names: &mut Names, option: &str, value: OsString) -> Option<()> {
    let value = value.into_string().ok().filter(|value| !value.is_empty())?;
    match option {
        "--guest-name" => names.guest = value,
        "--sound-name" => names.sound = value,
        "--sound-identity" => names.sound_identity = value,
        "--memory-views" => names.memory_views = Some(value),
        "--listening-ports" => names.listening_ports = Some(value),
        _ => names.app_audio = Some(value),
    }
    Some(())
}

/// The options that give the same names to the run in the container.
pub fn name_arguments(names: &Names) -> Vec<String> {
    let mut given = Vec::new();
    for (option, name) in [
        ("--guest-name", &names.guest),
        ("--sound-name", &names.sound),
        ("--sound-identity", &names.sound_identity),
    ] {
        given.extend([option.to_owned(), name.clone()]);
    }
    if let Some(place) = &names.app_audio {
        given.extend(["--app-audio".to_owned(), place.clone()]);
    }
    if let Some(place) = &names.listening_ports {
        given.extend(["--listening-ports".to_owned(), place.clone()]);
    }
    if let Some(place) = &names.memory_views {
        given.extend(["--memory-views".to_owned(), place.clone()]);
    }
    given
}

/// Where the service asks where shared memory is shown: the place `--memory-views` gave.
pub fn memory_views_place(names: &Names) -> Option<String> {
    names.memory_views.clone()
}

/// Answers the service at `place`, each time it asks, with what `views` says then. The thread
/// waits in a read of the pipe until a question comes, and ends with the connection: nothing
/// is counted or kept between questions. Windows counts a page that several processes map in
/// each of them, so the service needs to hear which page each shared one is.
pub fn answer_memory_views(
    place: Option<String>,
    build: String,
    views: Box<dyn Fn() -> dsx_protocol::host_api::types::MemoryViews + Send>,
) {
    let Some(place) = place else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("kernel memory views".into())
        .spawn(move || match crate::service_pipe::connect(&place) {
            Ok(connection) => {
                dsx_protocol::memory_views::answer(connection, &build, &*views, &|line: &str| {
                    eprintln!("{line}")
                })
            }
            Err(why) => eprintln!(
                "memory views: the service's pipe did not open, so the memory the guest's \
                 processes share is counted as Windows shares it: {why}"
            ),
        });
    if let Err(why) = spawned {
        eprintln!("memory views: no thread to answer the service: {why}");
    }
}

/// The devices read no folder of the host in the container: the service names the apps' icons.
pub fn read_by_devices(_names: &Names) -> Option<&Path> {
    None
}

/// Runs `run` while a proxy that asks who the user is hears it from here, with the user's
/// rights.
pub fn while_inside(
    container: &Container,
    run: impl FnOnce() -> std::io::Result<u32>,
) -> std::io::Result<u32> {
    let _signing = crate::sign::Signing::start(container)?;
    run()
}

/// Each pipe names the container it lets in itself.
pub fn let_connect(_container: &Container, _places: &[&str]) -> std::io::Result<()> {
    Ok(())
}

/// The container has the host itself keep the guest from the host's own services.
pub fn own_addresses() -> Option<dsx_kernel::guard::Ask> {
    None
}

/// Calls `tell` whenever the event `Local\dsx-kernel-memory-<process id>` is set. The thread
/// only waits for the event.
pub fn tell_memory_when_asked(tell: Box<dyn Fn() + Send>) {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};

    let name: Vec<u16> = format!("Local\\dsx-kernel-memory-{}", std::process::id())
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: the name ends with a zero; the event resets itself and starts unset.
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
    if event.is_null() {
        eprintln!(
            "the memory of the guest cannot be asked for: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    let event = event as usize;
    let told = std::thread::Builder::new()
        .name("kernel memory report".into())
        .spawn(move || {
            // SAFETY: the handle stays open as long as the process.
            while unsafe { WaitForSingleObject(event as _, INFINITE) } == WAIT_OBJECT_0 {
                tell();
            }
        });
    if let Err(why) = told {
        eprintln!("the memory of the guest cannot be asked for: {why}");
    }
}
