//! The kernel's process: enters the kernel in a file and runs the guest's processes.
//!
//! `dsx-process-kernel [--inside <container>] [--folder <name>=<path>]... <kernel image>
//! [command line]`. The process ends with the code the kernel halted with, or with 3 when its
//! code faulted, after saying where.
//!
//! `--folder` gives the kernel a folder of the host, which it mounts by that name
//! (`mount -t hosted <name> <where>`).
//!
//! With `--inside` it starts itself again in the host's container of that name, which lets
//! the kernel and its guest processes read the folders of this program and of the image, read
//! and write the folders given with `--folder`, and reach nothing else of the user's. It waits
//! for that run and ends with its code.

use std::process::ExitCode;

#[cfg(all(windows, target_arch = "x86_64"))]
fn inside(
    name: &str,
    shared: &[(String, std::path::PathBuf)],
    image: &std::path::Path,
    rest: &[String],
) -> std::io::Result<u32> {
    use dsx_process::contain::Container;

    let own = std::env::current_exe()?;
    let image = std::path::absolute(image)?;
    let programs = [own.parent(), image.parent()].into_iter().flatten();
    let shared_paths = shared.iter().map(|(_, path)| path.as_path());
    let folders: Vec<_> = programs.clone().chain(shared_paths.clone()).collect();
    let container = Container::open(name)?;
    let mut arguments = Vec::new();
    for (name, path) in shared {
        arguments.push("--folder".to_owned());
        arguments.push(format!("{name}={}", path.display()));
    }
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
        .and_then(|()| container.start(&own, &arguments)?.wait());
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

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> ExitCode {
    use dsx_kernel::start::{run_with, Ended, Options};
    use dsx_process::guests::Guests;
    use std::io::Write;

    let mut arguments = std::env::args_os().skip(1);
    let usage = "usage: dsx-process-kernel [--inside <container>] [--folder <name>=<path>]... \
                 <kernel image> [command line]";
    let mut container = None;
    let mut folders = Vec::new();
    let path = loop {
        let next = arguments.next();
        let known = match next.as_deref().and_then(|next| next.to_str()) {
            Some("--inside") => arguments.next().map(|name| container = Some(name)),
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
        return match inside(&name.to_string_lossy(), &folders, image.as_ref(), &rest) {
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
    let read = std::fs::read(&path).map_err(|why| format!("{}: {why}", path.to_string_lossy()));
    // The host process of a guest process is the program beside this one.
    let program = std::env::current_exe()
        .map(|own| own.with_file_name("dsx-process-host.exe"))
        .map_err(|why| format!("this program cannot find itself: {why}"));
    let (file, program) = match (read, program) {
        (Ok(file), Ok(program)) => (file, program),
        (Err(why), _) | (_, Err(why)) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    let options = Options {
        memory: 64 << 20,
        map_range: 1 << 30,
        // The kernel's records of so many pages take a quarter of the range above.
        file_room: 16 << 30,
        command_line,
        // As many processors as the host has, each a thread of this process.
        processors: std::thread::available_parallelism().map_or(1, |count| count.get()),
        folders,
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
        .spawn(|| {
            use std::io::Read;
            let mut bytes = [0u8; 256];
            while let Ok(read @ 1..) = std::io::stdin().lock().read(&mut bytes) {
                dsx_kernel::start::give_input(&bytes[..read]);
            }
        })
        .ok();
    let guests = Guests::new(program);
    match run_with(&file, &options, &mut show, &guests) {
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

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() -> ExitCode {
    eprintln!("this host has no compartments to run a guest's processes in yet");
    ExitCode::from(2)
}
