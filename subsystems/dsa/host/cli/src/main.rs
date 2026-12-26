//! dsa: asks the DSA service about the Android of the user who runs it. See the library
//! documentation for the commands.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A shell ends with its own exit code, which the host's pipelines read, and takes its
    // command's words as they are, so neither goes through the other commands' parsing.
    match args.first().map(String::as_str) {
        Some("shell") => std::process::exit(dsa_cli::shell::run_shell(&args[1..])),
        Some("path") => std::process::exit(dsa_cli::shell::run_path(&args[1..])),
        _ => {}
    }
    let invocation = match dsa_cli::parse(&args) {
        Ok(invocation) => invocation,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    // The settings app reads how the change went from the exit code, since an elevated run
    // has no output it can read.
    if invocation.command == dsa_cli::Command::VirtualizationFix {
        let (said, code) = dsa_cli::virtualization_fix(&invocation);
        if code == 0 {
            println!("{said}");
        } else {
            eprintln!("dsa: {said}");
        }
        return ExitCode::from(code);
    }
    let result = dsa_cli::connector(invocation.endpoint.as_deref())
        .and_then(|mut connector| dsa_cli::run(&invocation, &mut *connector));
    match result {
        Ok(line) => {
            // `dsa logcat` has printed its records as they came, and has nothing to add.
            if !line.is_empty() {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("dsa: {error}");
            ExitCode::FAILURE
        }
    }
}
