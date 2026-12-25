//! The guest's side of the host's terminal: a program of the guest with a terminal of its own, or
//! on pipes, whose bytes, size and exit code cross to the host.
//!
//! A subsystem hands in the program ([`std::process::Command`]) with all it decides: which user
//! runs it, with which environment, and what had to be allowed before. It also hands in where the
//! bytes go. The host's side is `dsx_process::shell_client`, and what crosses in between is the
//! subsystem's own.

#[cfg(any(target_os = "linux", target_os = "android"))]
#[path = "shell.linux.rs"]
mod guest;

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use guest::{exit_code, start, Shell};

/// The exit code of a shell that could not start, as a shell reports a command it could not run.
pub const NOT_STARTED: i32 = 127;

/// What a shell does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// It wrote these bytes: on pipes `stderr` keeps its two outputs apart, and a terminal has one.
    Output { data: Vec<u8>, stderr: bool },
    /// It took this many more bytes of its input. Half of the window is said at once, so a byte
    /// that is typed costs no message back.
    Taken(usize),
    /// It ended with this code, and all it wrote was said before.
    Exited(i32),
}

/// The arguments `sh` takes to run `command` as it is, with no shell syntax in between, or none
/// for an interactive shell.
pub fn arguments(command: &[String]) -> Vec<String> {
    if command.is_empty() {
        return Vec::new();
    }
    let mut arguments = vec!["-c".to_owned(), "exec \"$@\"".to_owned(), "sh".to_owned()];
    arguments.extend(command.iter().cloned());
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_fr6_a_command_runs_as_it_is_without_shell_syntax() {
        assert!(arguments(&[]).is_empty());
        assert_eq!(
            arguments(&["echo".into(), "$HOME; ls".into()]),
            ["-c", "exec \"$@\"", "sh", "echo", "$HOME; ls"]
        );
    }
}
