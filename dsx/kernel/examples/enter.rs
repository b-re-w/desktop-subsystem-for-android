//! Enters the kernel in a file and shows what it prints.
//!
//! `enter <kernel image> [command line]`. The process ends with the code the kernel halted
//! with, or with 3 when its code faulted, after saying where.

use std::io::Write;
use std::process::ExitCode;

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn main() -> ExitCode {
    use dsx_kernel::start::{run, Ended, Options};

    let mut arguments = std::env::args_os().skip(1);
    let Some(path) = arguments.next() else {
        eprintln!("usage: enter <kernel image> [command line]");
        return ExitCode::from(2);
    };
    let command_line = arguments
        .next()
        .map(|line| line.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = match std::fs::read(&path) {
        Ok(file) => file,
        Err(why) => {
            eprintln!("{}: {why}", path.to_string_lossy());
            return ExitCode::from(2);
        }
    };
    let options = Options {
        memory: 64 << 20,
        map_range: 1 << 30,
        command_line,
    };
    // Each piece is written through at once, so what the kernel said last is not lost if it
    // takes the process down.
    let mut show = |text: &[u8]| {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(text);
        let _ = out.flush();
    };
    match run(&file, &options, &mut show) {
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

#[cfg(not(all(target_arch = "x86_64", any(windows, target_os = "linux"))))]
fn main() -> ExitCode {
    let _ = writeln!(
        std::io::stderr(),
        "entering the kernel is not written for this host"
    );
    ExitCode::from(2)
}
