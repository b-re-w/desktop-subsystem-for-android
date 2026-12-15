//! The kernel's process: enters the kernel in a file and runs the guest's processes.
//!
//! `dsx-process-kernel <kernel image> [command line]`. The process ends with the code the
//! kernel halted with, or with 3 when its code faulted, after saying where.

use std::process::ExitCode;

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> ExitCode {
    use dsx_kernel::start::{run_with, Ended, Options};
    use dsx_process::guests::Guests;
    use std::io::Write;

    let mut arguments = std::env::args_os().skip(1);
    let Some(path) = arguments.next() else {
        eprintln!("usage: dsx-process-kernel <kernel image> [command line]");
        return ExitCode::from(2);
    };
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
        command_line,
        // As many processors as the host has, each a thread of this process.
        processors: std::thread::available_parallelism().map_or(1, |count| count.get()),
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
