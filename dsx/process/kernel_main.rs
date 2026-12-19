//! The kernel's process: enters the kernel in a file and runs the guest's processes.
//!
//! `dsx-process-kernel [--inside <container>] [--folder <name>=<path>]...
//! [--link <name>=<place>]... [--service-link <name>=<place>]... [--memory <MiB>] [--power-button]
//! [--first-files <archive>] [--guest-name <name>] [--sound-name <name>]
//! [--sound-identity <text>] [--app-audio <place>] [--app-programs <folder>] [--icon-group <id>]
//! [--disk-key <disk>]... <kernel image> [command line]`. The process ends with the code the kernel halted with, or
//! with 3 when its code faulted, after saying where.
//!
//! `--folder` gives the kernel a folder of the host, which it mounts by that name
//! (`mount -t hosted <name> <where>`).
//!
//! `--link` gives the guest a program of the host to connect to by that name: the one behind the
//! named pipe at that place. The pipe has to belong to this program's user, and with
//! `--service-link` to the host's own service (SYSTEM): a pipe somebody else made there is closed
//! again and the guest has no connection. For each, this process has a pipe of its own,
//! `\\.\pipe\LOCAL\<the place's last part>.listens`, which only that keeper may open: the program
//! opens it once whenever it begins to listen, also after it started again, and the guest's
//! programs that wait for it are woken (`dsx_kernel::links::listening_again`).
//!
//! `--memory` says how much memory the kernel has, 64 MiB when it is not given. The host computer
//! gives a page when it is first used. `--first-files` names an archive of the guest's first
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
//! host's devices for them while a connection wants them (`devices.mingw.rs`). `--guest-name`
//! is what its log calls the guest, `--sound-name` the name the guest's sound has in the host's
//! volume mixer, and `--sound-identity` what that line's identity is made from. Each app's
//! sound plays as that app there: `--app-audio` is the pipe of the host's service that says
//! which app each output plays and takes the volumes the user sets, `--app-programs` the folder
//! of the apps' window programs whose icons their lines show, and `--icon-group` the icon's
//! resource in those programs.
//!
//! With `--inside` it starts itself again in the host's container of that name, which lets
//! the kernel and its guest processes read the folders of this program and of the image, read
//! and write the folders given with `--folder`, and reach nothing else of the user's. It waits
//! for that run and ends with its code.

use std::process::ExitCode;

#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[path = "devices.mingw.rs"]
mod devices;
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[path = "service_pipe.mingw.rs"]
mod service_pipe;

/// Files of the host the kernel's process reads besides its own.
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
struct Reads<'a> {
    /// The archive of the guest's first files.
    first_files: Option<&'a std::path::Path>,
    /// The folder of the apps' window programs.
    app_programs: Option<&'a std::path::Path>,
}

#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
fn inside(
    name: &str,
    machine: &[String],
    shared: &[(String, std::path::PathBuf)],
    links: &[dsx_kernel::links::Program],
    reads: Reads<'_>,
    image: &std::path::Path,
    rest: &[String],
) -> std::io::Result<u32> {
    let Reads {
        first_files,
        app_programs,
    } = reads;
    use dsx_kernel::links::Keeper;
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
    // The apps' window programs are read for their icons.
    .chain(app_programs)
    .collect();
    // Each folder once: what is let in is taken back the same number of times.
    read.sort();
    read.dedup();
    let programs = read.into_iter();
    let shared_paths = shared.iter().map(|(_, path)| path.as_path());
    let folders: Vec<_> = programs.clone().chain(shared_paths.clone()).collect();
    let container = Container::open(name)?;
    let mut arguments = Vec::new();
    for (name, path) in shared {
        arguments.push("--folder".to_owned());
        arguments.push(format!("{name}={}", path.display()));
    }
    for program in links {
        arguments.push(match program.keeper {
            Keeper::User => "--link".to_owned(),
            Keeper::Service => "--service-link".to_owned(),
        });
        arguments.push(format!("{}={}", program.name, program.place));
    }
    if let Some(files) = &first_files {
        arguments.push("--first-files".to_owned());
        arguments.push(files.to_string_lossy().into_owned());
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
        // A proxy that asks who the user is hears it from here, with the user's rights.
        .and_then(|()| dsx_process::sign::Signing::start(&container))
        .and_then(|_signing| container.start(&own, &arguments)?.wait());
    // The folders and the host are left as they were, however the run went.
    let dismissed: std::io::Result<Vec<()>> = folders
        .iter()
        .map(|folder| container.dismiss(folder))
        .collect();
    let removed = Container::remove(name);
    let ended = ended?;
    dismissed?;
    removed?;
    Ok(ended)
}

#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
fn main() -> ExitCode {
    use dsx_kernel::links::{Keeper, Program};
    use dsx_kernel::start::{run_image, Ended, Options};
    use dsx_process::guests::Guests;
    use std::io::Write;

    let given: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // The video decoders and the cameras ask a child of this program what this computer has.
    if let Some(answer) = devices::child_answer(&given) {
        print!("{answer}");
        return ExitCode::SUCCESS;
    }
    let mut arguments = given.into_iter();
    let usage = "usage: dsx-process-kernel [--inside <container>] [--folder <name>=<path>]... \
                 [--link <name>=<place>]... [--service-link <name>=<place>]... \
                 [--memory <MiB>] [--power-button] [--first-files <archive>] \
                 [--guest-name <name>] [--sound-name <name>] [--sound-identity <text>] \
                 [--app-audio <place>] [--app-programs <folder>] [--icon-group <id>] \
                 [--disk-key <disk>]... <kernel image> [command line]";
    let mut container = None;
    let mut folders = Vec::new();
    let mut links = Vec::new();
    let mut memory: usize = 64;
    let mut power_button = false;
    let mut first_files = None;
    let mut disk_keys: Vec<String> = Vec::new();
    let mut names = devices::Names {
        guest: "the guest".to_owned(),
        sound: "Guest".to_owned(),
        sound_identity: "dsx".to_owned(),
        app_audio: None,
        app_programs: None,
        icon_group: 0,
    };
    let path = loop {
        let next = arguments.next();
        let known = match next.as_deref().and_then(|next| next.to_str()) {
            Some("--inside") => arguments.next().map(|name| container = Some(name)),
            Some("--memory") => arguments
                .next()
                .and_then(|size| size.to_str()?.parse().ok())
                .filter(|size| (1..=1 << 20).contains(size))
                .map(|size| memory = size),
            Some("--power-button") => {
                power_button = true;
                Some(())
            }
            Some("--first-files") => arguments.next().map(|file| first_files = Some(file)),
            Some("--disk-key") => arguments
                .next()
                .and_then(|name| name.into_string().ok())
                .filter(|name| (1..32).contains(&name.len()) && !name.contains(['/', '=']))
                .map(|name| disk_keys.push(name)),
            Some(which @ ("--guest-name" | "--sound-name" | "--sound-identity")) => arguments
                .next()
                .and_then(|name| name.into_string().ok())
                .filter(|name| !name.is_empty())
                .map(|name| match which {
                    "--guest-name" => names.guest = name,
                    "--sound-name" => names.sound = name,
                    _ => names.sound_identity = name,
                }),
            Some("--app-audio") => arguments
                .next()
                .and_then(|place| place.into_string().ok())
                .filter(|place| !place.is_empty())
                .map(|place| names.app_audio = Some(place)),
            Some("--app-programs") => arguments
                .next()
                .and_then(|folder| std::path::absolute(folder).ok())
                .map(|folder| names.app_programs = Some(folder)),
            Some("--icon-group") => arguments
                .next()
                .and_then(|id| id.to_str()?.parse().ok())
                .map(|id| names.icon_group = id),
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
            Some("--folder") => arguments
                .next()
                .as_deref()
                .and_then(|folder| folder.to_str()?.split_once('='))
                .and_then(|(name, path)| {
                    let path = std::path::absolute(path).ok()?;
                    folders.push((name.to_owned(), path));
                    Some(())
                }),
            _ => match next {
                Some(path) => break path,
                None => None,
            },
        };
        if known.is_none() {
            eprintln!("{usage}");
            return ExitCode::from(2);
        }
    };
    if let Some(name) = container {
        let image = path;
        let rest: Vec<String> = arguments
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let mut machine = vec!["--memory".to_owned(), memory.to_string()];
        if power_button {
            machine.push("--power-button".to_owned());
        }
        for (option, name) in [
            ("--guest-name", &names.guest),
            ("--sound-name", &names.sound),
            ("--sound-identity", &names.sound_identity),
        ] {
            machine.extend([option.to_owned(), name.clone()]);
        }
        if let Some(place) = &names.app_audio {
            machine.extend(["--app-audio".to_owned(), place.clone()]);
        }
        if let Some(folder) = &names.app_programs {
            machine.extend([
                "--app-programs".to_owned(),
                folder.to_string_lossy().into_owned(),
            ]);
        }
        machine.extend(["--icon-group".to_owned(), names.icon_group.to_string()]);
        // The program in the container reads the keys from the input, which it is given.
        for disk in &disk_keys {
            machine.extend(["--disk-key".to_owned(), disk.clone()]);
        }
        return match inside(
            &name.to_string_lossy(),
            &machine,
            &folders,
            &links,
            Reads {
                first_files: first_files.as_deref().map(std::path::Path::new),
                app_programs: names.app_programs.as_deref(),
            },
            image.as_ref(),
            &rest,
        ) {
            Ok(code) => ExitCode::from(code as u8),
            Err(why) => {
                eprintln!("the kernel could not be run in the container: {why}");
                ExitCode::from(2)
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
        .map(|own| own.with_file_name("dsx-process-host.exe"))
        .map_err(|why| format!("this program cannot find itself: {why}"));
    // The image is read through the host's cache of its file, and its code stays there.
    let image = dsx_memory::CodeFile::open(std::path::Path::new(&path))
        .map_err(|why| format!("{}: {why}", path.to_string_lossy()));
    let (file, first_files, program) = match (image, files, program) {
        (Ok(file), Ok(files), Ok(program)) => (file, files, program),
        (Err(why), _, _) | (_, Err(why), _) | (_, _, Err(why)) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    // The keys come first on the input, before anything typed for the console.
    for disk in &disk_keys {
        use std::io::Read;
        let mut key = [0u8; dsx_kernel::start::DISK_KEY];
        if let Err(why) = std::io::stdin().lock().read_exact(&mut key) {
            eprintln!("the key of the disk {disk} did not come on the input: {why}");
            return ExitCode::from(2);
        }
        dsx_kernel::start::give_disk_key(disk, key);
        key.fill(0);
    }
    let devices = devices::Devices::new();
    let options = Options {
        memory: memory << 20,
        map_range: 1 << 30,
        // The kernel's records of so many pages take a quarter of the range above.
        file_room: 16 << 30,
        command_line,
        // As many processors as the host has, each a thread of this process.
        processors: std::thread::available_parallelism().map_or(1, |count| count.get()),
        folders,
        links,
        served: devices.served(),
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
    // The guests live as long as the process: the thread that tells of their memory waits for
    // ever.
    let guests: &'static Guests = Box::leak(Box::new(Guests::new(program)));
    tell_memory_when_asked(guests);
    match run_image(&file, options, &mut show, guests) {
        Ok(Ended::Halted(code)) => ExitCode::from(code as u8),
        Ok(Ended::Faulted(fault)) => {
            eprintln!("{fault}");
            ExitCode::from(3)
        }
        Err(why) => {
            eprintln!("{why}");
            ExitCode::from(2)
        }
    }
}

/// Whoever measures the guest's memory sets the event `Local\dsx-kernel-memory-<process id>`,
/// and this process answers with one line on its error output: how much of the kernel's memory
/// no guest process maps, which is the kernel's own, and how much guest processes share. With
/// the private memory of each guest process, that is all the guest uses, each page counted once.
/// The thread only waits for the event.
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
fn tell_memory_when_asked(guests: &'static dsx_process::guests::Guests) {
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
                let held = guests.memory();
                eprintln!(
                    "memory: the kernel's own {} KiB, shared with guest processes {} KiB, \
                     in pieces of one guest process alone (its own) {} KiB",
                    held.alone >> 10,
                    held.shared >> 10,
                    held.own >> 10
                );
            }
        });
    if let Err(why) = told {
        eprintln!("the memory of the guest cannot be asked for: {why}");
    }
}

#[cfg(not(all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))))]
fn main() -> ExitCode {
    eprintln!("this host has no compartments to run a guest's processes in yet");
    ExitCode::from(2)
}
