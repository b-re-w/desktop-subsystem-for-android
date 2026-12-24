//! The kernel's process: enters the kernel in a file and runs the guest's processes.
//!
//! `dsx-process-kernel [--inside <container> [--as <user>]] [--folder <name>=<path>]...
//! [--offered <place>] [--link <name>=<place>]... [--service-link <name>=<place>]...
//! [--memory <MiB>] [--power-button] [--first-files <archive>] [<the devices' names>]...
//! [--disk-key <disk>]... <kernel image> [command line]`. The process ends with the code the kernel halted with, or
//! with 3 when its code faulted, after saying where.
//!
//! `--folder` gives the kernel a folder of the host, which it mounts by that name
//! (`mount -t hosted <name> <where>`). The path `*` is every drive the host has at the moment it
//! is asked, each a folder there, for a kernel outside a container.
//!
//! `--offered` is where a program of the user's answers that offers more folders, which come and
//! go while the kernel runs (`dsx_files::folder::Offered`): that program opens their files, so a
//! container is let into none of them, and one that is taken away is closed at once. The guest
//! mounts them by their names as the others.
//!
//! `--link` gives the guest a program of the host to connect to by that name: the one that
//! answers at that place (a named pipe on Windows, a Unix socket on Linux). The place has to
//! belong to this program's user, and with `--service-link` to the host's own service: one that
//! somebody else made there is closed again and the guest has no connection. The program can say
//! whenever it begins to listen, also after it started again, and the guest's programs that wait
//! for it are woken (`dsx_kernel::links::listening_again`). A connection that finds the program's
//! queue full waits for room, as one waits for a busy pipe on Windows: on Linux the program keeps
//! what `listening_again` gives while it listens and says over it when it has room again
//! (`Listening::has_room`).
//!
//! `--memory` says how much memory the kernel has, 64 MiB when it is not given. The host computer
//! gives a page when it is first used. On Linux `--memory-in` names a folder of a file system in
//! memory to have it in, which `--inside` gives by itself where there is a `--device`; without one
//! the guest has no such device. `--first-files` names an archive of the guest's first
//! files, which the kernel unpacks before it starts its first program.
//!
//! `--disk-key` says that the kernel's writable disk of that name is encrypted, and that its key
//! is the next 32 bytes of this program's input, before anything else there: the first disk's
//! first, in the order the options are given. Whoever starts this program writes them into the
//! pipe it gives it, so the key is never in a file or on a command line. The kernel takes it as
//! it adds the disk, and this process forgets it then.
//!
//! With `--power-button` the end of this program's input is the machine's power button: the
//! kernel is asked to power off, which ends the guest's programs and writes what is not on its
//! disks yet.
//!
//! The guest's sound, microphone, video codecs, cameras and sensors are this program's own: the
//! guest reaches them as `audio`, `video`, `camera` and `sensors`, and this program uses the
//! host's devices for them while a connection wants them (`devices.rs`). What the host shows of
//! them is named with options of each host's own (`kernel_main.mingw.rs`,
//! `kernel_main.linux.rs`): what the log calls the guest, the guest's sound in the host's mixer,
//! and where the host's services that follow each app's sound are.
//!
//! `--system-folder <name>=<path>` names a folder of the host's own system for the guest to mount,
//! which the guest only reads, such as the one a driver's libraries are in; `--device <path>`
//! names a node of the host's driver that the kernel serves a device of the guest's from.
//!
//! With `--inside` it starts itself again in the host's container of that name, which lets
//! the kernel and its guest processes read the folders of this program and of the image, read
//! and write the folders given with `--folder`, and reach nothing else of the user's. It waits
//! for that run and ends with its code. `--as` names the user of the host whose container it is
//! and whom the run inside is, when the host's administrator starts this program, as a service of
//! the host does for one of its users.
//!
//! Whoever measures the guest's memory asks this process, each host its own way, and it answers
//! with one line on its error output: how much of the kernel's memory no guest process maps,
//! which is the kernel's own, and how much guest processes share. With the private memory of
//! each guest process, that is all the guest uses, each page counted once.

#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[cfg_attr(windows, path = "kernel_main.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "kernel_main.linux.rs")]
#[cfg_attr(target_os = "macos", path = "kernel_main.macos.rs")]
mod host;

#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
use dsx_process::devices;

/// What of the host the kernel's process reaches besides its own files.
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
struct Reaches<'a> {
    /// The archive of the guest's first files.
    first_files: Option<&'a std::path::Path>,
    /// What the devices read of the host's ([`host::read_by_devices`]).
    devices: Option<&'a std::path::Path>,
    /// Folders of the host's system for the guest to mount.
    system: &'a [(String, std::path::PathBuf)],
    /// Nodes of the host's drivers.
    nodes: &'a [std::path::PathBuf],
    /// Where the host's program that says which app each output plays answers.
    app_audio: Option<&'a str>,
    /// Where the host's program that offers folders answers.
    offered: Option<&'a str>,
}

#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn inside(
    (name, user): (&str, Option<&str>),
    machine: &[String],
    shared: &[(String, std::path::PathBuf)],
    links: &[dsx_kernel::links::Program],
    reaches: Reaches<'_>,
    image: &std::path::Path,
    rest: &[String],
) -> std::io::Result<u32> {
    let Reaches {
        first_files,
        devices,
        system,
        nodes,
        app_audio,
        offered,
    } = reaches;
    use dsx_kernel::links::Keeper;
    use dsx_kernel::start::EVERY_DRIVE;
    use dsx_process::contain::Container;

    let own = std::env::current_exe()?;
    let image = std::path::absolute(image)?;
    let first_files = first_files.map(std::path::absolute).transpose()?;
    let mut read: Vec<_> = [
        Some(own.as_path()),
        Some(image.as_path()),
        first_files.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(std::path::Path::parent)
    .chain(devices)
    .collect();
    // Where the container has files of its own, those of the system are shown in it. Elsewhere
    // every program of the host reads them already, one in the container too.
    let shown = |paths| {
        if host::OWN_FILES {
            paths
        } else {
            Default::default()
        }
    };
    read.extend(shown(Vec::from_iter(
        system.iter().map(|(_, path)| path.as_path()),
    )));
    let nodes = shown(Vec::from_iter(nodes.iter().map(|path| path.as_path())));
    // The driver behind a node uses programs' memory by its address: the kernel's memory is where
    // what the driver still holds can be taken out of it.
    let memory_in = host::KERNEL_MEMORY.filter(|_| !nodes.is_empty());
    // Each folder once: what is let in is taken back the same number of times.
    read.sort();
    read.dedup();
    let programs = read.into_iter();
    let shared_paths = (shared.iter().map(|(_, path)| path.as_path())).chain(nodes);
    // No host lets a container into every drive: they are offered.
    if (shared_paths.clone()).any(|path| path.as_os_str() == EVERY_DRIVE) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a container has the drives only from the program that offers them",
        ));
    }
    let folders: Vec<_> = programs.clone().chain(shared_paths.clone()).collect();
    let places: Vec<&str> = (links.iter().map(|link| link.place.as_str()))
        .chain(offered)
        .chain(app_audio)
        .collect();
    let container = match user {
        Some(user) => Container::open_for(name, user)?,
        None => Container::open(name)?,
    };
    let mut arguments = Vec::new();
    for (name, path) in shared {
        arguments.push("--folder".to_owned());
        arguments.push(format!("{name}={}", path.display()));
    }
    for (name, path) in system {
        arguments.push("--system-folder".to_owned());
        arguments.push(format!("{name}={}", path.display()));
    }
    for program in links {
        arguments.push(match program.keeper {
            Keeper::User => "--link".to_owned(),
            Keeper::Service => "--service-link".to_owned(),
        });
        arguments.push(format!("{}={}", program.name, program.place));
    }
    if let Some(place) = offered {
        arguments.extend(["--offered".to_owned(), place.to_owned()]);
    }
    if let Some(files) = &first_files {
        arguments.push("--first-files".to_owned());
        arguments.push(files.to_string_lossy().into_owned());
    }
    if let Some(folder) = memory_in {
        arguments.push("--memory-in".to_owned());
        arguments.push(folder.to_owned());
    }
    arguments.extend_from_slice(machine);
    arguments.push(image.to_string_lossy().into_owned());
    arguments.extend_from_slice(rest);
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let ended = programs
        .clone()
        .try_for_each(|folder| container.admit(folder))
        .and_then(|()| {
            shared_paths
                .clone()
                .try_for_each(|folder| container.admit_writing(folder))
        })
        .and_then(|()| host::let_connect(&container, &places))
        .and_then(|()| {
            host::while_inside(&container, || container.start(&own, &arguments)?.wait())
        });
    // The folders and the host are left as they were, however the run went.
    let dismissed: std::io::Result<Vec<()>> = folders
        .iter()
        .map(|folder| container.dismiss(folder))
        .collect();
    let removed = Container::remove(name);
    let ended = ended?;
    // The kernel's process says why it ends itself, and nothing when the host ends it.
    if let Some(why) = dsx_process::ended::by_the_host(ended) {
        eprintln!("the kernel's process was ended by the host: {why}");
    }
    dismissed?;
    removed?;
    Ok(ended)
}

#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn main() {
    dsx_process::ended::end(ended())
}

/// Runs what the arguments say, and gives the code to end with.
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn ended() -> u32 {
    use dsx_kernel::links::{Keeper, Program};
    use dsx_kernel::start::{run_image, Connect, Ended, Options, EVERY_DRIVE};
    use dsx_process::guests::Guests;
    use std::io::Write;
    use std::path::PathBuf;

    let given: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // The video decoders and the cameras may ask a child of this program what this computer has.
    if let Some(answer) = host::child_answer(&given) {
        print!("{answer}");
        return 0;
    }
    // Before any thread: each one this process makes keeps the host's settings of this one.
    host::prepare();
    let mut arguments = given.into_iter();
    let usage = format!(
        "usage: dsx-process-kernel [--inside <container> [--as <user>]] [--folder <name>=<path>]... \
         [--system-folder <name>=<path>]... [--device <path>]... [--offered <place>] \
         [--link <name>=<place>]... [--service-link <name>=<place>]... \
         [--memory <MiB>] [--memory-in <folder>] [--power-button] [--first-files <archive>] {} \
         [--disk-key <disk>]... <kernel image> [command line]",
        host::NAME_USAGE
    );
    let mut container = None;
    let mut user = None;
    let mut folders = Vec::new();
    let mut system = Vec::new();
    let mut nodes = Vec::new();
    let mut links = Vec::new();
    let mut offered: Option<String> = None;
    let mut memory: usize = 64;
    let mut memory_in: Option<std::path::PathBuf> = None;
    let mut power_button = false;
    let mut first_files = None;
    let mut disk_keys: Vec<String> = Vec::new();
    let mut names = host::names();
    let path = loop {
        let next = arguments.next();
        let known = match next.as_deref().and_then(|next| next.to_str()) {
            Some("--inside") => arguments.next().map(|name| container = Some(name)),
            Some("--as") => arguments
                .next()
                .and_then(|name| name.into_string().ok())
                .map(|name| user = Some(name)),
            Some("--memory") => arguments
                .next()
                .and_then(|size| size.to_str()?.parse().ok())
                .filter(|size| (1..=1 << 20).contains(size))
                .map(|size| memory = size),
            Some("--memory-in") => arguments
                .next()
                .map(|folder| memory_in = Some(folder.into())),
            Some("--power-button") => {
                power_button = true;
                Some(())
            }
            Some("--first-files") => arguments.next().map(|file| first_files = Some(file)),
            Some("--offered") => arguments
                .next()
                .and_then(|place| place.into_string().ok())
                .map(|place| offered = Some(place)),
            Some("--disk-key") => arguments
                .next()
                .and_then(|name| name.into_string().ok())
                .filter(|name| (1..32).contains(&name.len()) && !name.contains(['/', '=']))
                .map(|name| disk_keys.push(name)),
            Some(option) if host::NAME_OPTIONS.contains(&option) => arguments
                .next()
                .and_then(|value| host::name_option(&mut names, option, value)),
            Some(kind @ ("--link" | "--service-link")) => arguments
                .next()
                .as_deref()
                .and_then(|link| link.to_str()?.split_once('='))
                .filter(|(name, _)| (1..=64).contains(&name.len()) && !name.contains('/'))
                .map(|(name, place)| {
                    links.push(Program {
                        name: name.to_owned(),
                        place: place.to_owned(),
                        keeper: match kind {
                            "--service-link" => Keeper::Service,
                            _ => Keeper::User,
                        },
                    })
                }),
            Some("--device") => arguments
                .next()
                .and_then(|node| std::path::absolute(node).ok())
                .map(|node| nodes.push(node)),
            Some(kind @ ("--folder" | "--system-folder")) => arguments
                .next()
                .as_deref()
                .and_then(|folder| folder.to_str()?.split_once('='))
                .and_then(|(name, path)| {
                    let path = if path == EVERY_DRIVE {
                        PathBuf::from(path)
                    } else {
                        std::path::absolute(path).ok()?
                    };
                    let of_its_kind = match kind {
                        "--folder" => &mut folders,
                        _ => &mut system,
                    };
                    of_its_kind.push((name.to_owned(), path));
                    Some(())
                }),
            _ => match next {
                Some(path) => break path,
                None => None,
            },
        };
        if known.is_none() {
            eprintln!("{usage}");
            return 2;
        }
    };
    // Without a container this program is whoever started it.
    if user.is_some() && container.is_none() {
        eprintln!("{usage}");
        return 2;
    }
    if let Some(name) = container {
        let image = path;
        let rest: Vec<String> = arguments
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let mut machine = vec!["--memory".to_owned(), memory.to_string()];
        if power_button {
            machine.push("--power-button".to_owned());
        }
        machine.extend(host::name_arguments(&names));
        // The program in the container reads the keys from the input, which it is given.
        for disk in &disk_keys {
            machine.extend(["--disk-key".to_owned(), disk.clone()]);
        }
        return match inside(
            (&name.to_string_lossy(), user.as_deref()),
            &machine,
            &folders,
            &links,
            Reaches {
                first_files: first_files.as_deref().map(std::path::Path::new),
                devices: host::read_by_devices(&names),
                system: &system,
                nodes: &nodes,
                app_audio: names.app_audio.as_deref(),
                offered: offered.as_deref(),
            },
            image.as_ref(),
            &rest,
        ) {
            Ok(code) => code,
            Err(why) => {
                eprintln!("the kernel could not be run in the container: {why}");
                2
            }
        };
    }
    let command_line = arguments
        .next()
        .map(|line| line.to_string_lossy().into_owned())
        .unwrap_or_default();
    let read = |path: &std::ffi::OsStr| {
        std::fs::read(path).map_err(|why| format!("{}: {why}", path.to_string_lossy()))
    };
    let files = first_files.as_deref().map_or(Ok(Vec::new()), read);
    // The host process of a guest process is the program beside this one.
    let program = std::env::current_exe()
        .map(|own| own.with_file_name(host::GUEST_PROGRAM))
        .map_err(|why| format!("this program cannot find itself: {why}"));
    // The image is read through the host's cache of its file, and its code stays there.
    let image = dsx_memory::CodeFile::open(std::path::Path::new(&path))
        .map_err(|why| format!("{}: {why}", path.to_string_lossy()));
    let (file, first_files, program) = match (image, files, program) {
        (Ok(file), Ok(files), Ok(program)) => (file, files, program),
        (Err(why), _, _) | (_, Err(why), _) | (_, _, Err(why)) => {
            eprintln!("{why}");
            return 2;
        }
    };
    // The keys come first on the input, before anything typed for the console.
    for disk in &disk_keys {
        use std::io::Read;
        let mut key = [0u8; dsx_kernel::start::DISK_KEY];
        if let Err(why) = std::io::stdin().lock().read_exact(&mut key) {
            eprintln!("the key of the disk {disk} did not come on the input: {why}");
            return 2;
        }
        dsx_kernel::start::give_disk_key(disk, key);
        key.fill(0);
    }
    folders.append(&mut system);
    let devices = devices::Devices::new();
    let options = Options {
        memory: memory << 20,
        map_range: 1 << 30,
        // The kernel's records of so many pages take a quarter of the range above.
        file_room: 16 << 30,
        memory_in,
        command_line,
        // As many processors as the host has, in all its groups, each a thread of this process.
        processors: dsx_kernel::processors::count(),
        folders,
        offered: offered
            .map(|place| Connect::new(move || dsx_process::link_listener::connect_passing(&place))),
        links,
        served: devices.served(),
        own_addresses: host::own_addresses(),
        first_files,
        // Its other processors may wait for ever for the one that is gone.
        on_fault: Some(|fault| {
            eprintln!("{fault}");
            std::process::exit(3)
        }),
    };
    // Each piece is written through at once, so what the kernel said last is not lost if it
    // takes the process down.
    let mut show = |text: &[u8]| {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(text);
        let _ = out.flush();
    };
    // What is typed for this process goes to the kernel's console, as it comes. The thread
    // waits in the read and ends with the input; the process does not wait for it.
    std::thread::Builder::new()
        .name("kernel console input".into())
        .spawn(move || {
            use std::io::Read;
            let mut bytes = [0u8; 256];
            while let Ok(read @ 1..) = std::io::stdin().lock().read(&mut bytes) {
                dsx_kernel::start::give_input(&bytes[..read]);
            }
            if power_button {
                dsx_kernel::start::ask_power_off();
            }
        })
        .ok();
    devices.serve(
        concat!("dsx-process-kernel ", env!("CARGO_PKG_VERSION")),
        names,
    );
    // The guests live as long as the process, as does what tells of their memory.
    let guests: &'static Guests = Box::leak(Box::new(Guests::new(program)));
    host::tell_memory_when_asked(Box::new(move || {
        let held = guests.memory();
        eprintln!(
            "memory: the kernel's own {} KiB, shared with guest processes {} KiB, \
             in pieces of one guest process alone (its own) {} KiB",
            held.alone >> 10,
            held.shared >> 10,
            held.own >> 10
        );
    }));
    match run_image(&file, options, &mut show, guests) {
        Ok(Ended::Halted(code)) => code as u32,
        Ok(Ended::Faulted(fault)) => {
            eprintln!("{fault}");
            3
        }
        Err(why) => {
            eprintln!("{why}");
            2
        }
    }
}

#[cfg(not(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
)))]
fn main() {
    eprintln!("this host has no compartments to run a guest's processes in yet");
    std::process::exit(2)
}
