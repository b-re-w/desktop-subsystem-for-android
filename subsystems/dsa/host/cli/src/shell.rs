//! `dsa shell` and `dsa path`: a shell in the user's Android for the host's terminal, and the
//! path rule between the host and Android.
//!
//! `dsa shell` opens an interactive shell; `dsa shell -- <command> [args]` runs one command and
//! exits with its exit code, its standard output and standard error kept apart, so it works in
//! a host pipeline. `--android <major>` names the Android version a terminal profile opens; when
//! another one runs, the user may move to it in that terminal ([`crate::version_move`]).
//! When the terminal is a console the shell gets a terminal of its own in Android, the console
//! goes to raw input (control characters reach Android, which makes them its signals), and each
//! change of the window's size follows to Android as it happens.
//!
//! `dsa path <host path>` prints Android's path for a host file; `dsa path -w <Android path>`
//! prints the host's path for an Android file. A folder whose sharing is off has no path on
//! the other side, and the command says so.

use std::io::{IsTerminal, Write};
use std::time::Duration;

use dsa_host_core::host_api::ShellReply;
use dsa_host_core::terminal::{self, PathPlaces, SharedFolder, Sharing, ShellSpec};
use dsx_process::console;

use crate::version_move::{self, Person};

/// The exit code for a shell that never ran: the service or Android could not be reached.
const NOT_RUN: i32 = terminal::NOT_STARTED;

/// What `dsa shell` was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellArgs {
    pub android: Option<u32>,
    pub command: Vec<String>,
}

/// Parses the arguments after `shell`.
pub fn parse_shell(args: &[String]) -> Result<ShellArgs, String> {
    let mut android = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--" => break,
            terminal::ANDROID_OPTION => {
                let value = rest
                    .next()
                    .ok_or("--android takes an Android version, such as 17")?;
                android = Some(
                    value
                        .parse()
                        .map_err(|_| format!("--android takes a version number, not {value:?}"))?,
                );
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "dsa shell takes --android <version>, then -- and a command; not {other:?}"
                ))
            }
            _ => {
                // A command without `--` is taken as it is, as `wsl ls` would.
                let mut command = vec![arg.clone()];
                command.extend(rest.cloned());
                return Ok(ShellArgs { android, command });
            }
        }
    }
    Ok(ShellArgs {
        android,
        command: rest.cloned().collect(),
    })
}

/// Runs `dsa shell` and returns the exit code to end with: the shell's own, or
/// [`NOT_RUN`] when it never ran.
pub fn run_shell(args: &[String]) -> i32 {
    let args = match parse_shell(args) {
        Ok(args) => args,
        Err(why) => {
            eprintln!("dsa: {why}");
            return 2;
        }
    };
    match shell(&args) {
        Ok(code) => code,
        Err(why) => {
            eprintln!("dsa: {why}");
            NOT_RUN
        }
    }
}

fn shell(args: &ShellArgs) -> Result<i32, String> {
    let mut connector = crate::connector(None)?;
    let starter = crate::default_starter(None);
    let mut client = crate::connect(
        &mut *connector,
        starter.as_deref(),
        true,
        Duration::from_secs(10),
    )?;
    if let Some(wanted) = args.android {
        // Moving to another version takes the user's word, given in this terminal.
        let mut person = version_move::TerminalPerson::here();
        version_move::run_version(
            &mut *connector,
            &mut client,
            wanted,
            person.as_mut().map(|person| person as &mut dyn Person),
            &mut version_move::as_administrator,
            terminal::START_WAIT,
        )?;
    }
    let pty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let (rows, cols) = if pty {
        console::size().unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    let spec = ShellSpec {
        command: args.command.clone(),
        rows,
        cols,
        pty,
    };
    let mut stream = client.open_shell(&spec).map_err(|e| e.to_string())?;
    let input = stream.input().map_err(|e| e.to_string())?;
    // Raw input from here until the guard goes, also when this returns early.
    let _raw = if pty { Some(console::raw()?) } else { None };
    console::carry_input(input, pty);
    let mut stdout = std::io::stdout().lock();
    loop {
        match stream.reply() {
            Ok(ShellReply::Output { data, stderr }) => {
                if stderr {
                    let mut err = std::io::stderr().lock();
                    let _ = err.write_all(&data);
                    let _ = err.flush();
                } else {
                    let _ = stdout.write_all(&data);
                    let _ = stdout.flush();
                }
            }
            Ok(ShellReply::Exited { code, error }) => {
                drop(_raw);
                if let Some(why) = error {
                    eprintln!("dsa: {why}");
                }
                return Ok(code);
            }
            Err(why) => return Err(format!("the shell's connection ended ({why})")),
        }
    }
}

/// Runs `dsa path [-w|-u] <path>` and returns the exit code.
pub fn run_path(args: &[String]) -> i32 {
    let (to_host, path) = match args {
        [flag, path] if flag == "-w" => (true, path),
        [flag, path] if flag == "-u" => (false, path),
        [path] => (false, path),
        _ => {
            eprintln!("dsa: dsa path takes [-u|-w] and one path");
            return 2;
        }
    };
    let places = places();
    let result = if to_host {
        terminal::to_host_path(path, &places)
    } else {
        terminal::to_guest_path(path, &places)
    };
    match result {
        Ok(path) => {
            println!("{path}");
            0
        }
        Err(why) => {
            eprintln!("dsa: {why}");
            1
        }
    }
}

/// Where this host shows Android's files and the user's folders Android sees.
fn places() -> PathPlaces {
    use dsx_files::file_share::FOLDERS;
    let folders = user_folders();
    let sharing = shared_now();
    PathPlaces {
        view_root: view_root(),
        shared_roots: terminal::SHARED_ROOTS
            .iter()
            .map(|s| s.to_string())
            .collect(),
        shared: FOLDERS
            .iter()
            .filter_map(|name| {
                folders.as_ref()?.folder(name).map(|path| SharedFolder {
                    name: name.to_string(),
                    host: path.display().to_string(),
                    sharing: match &sharing {
                        Ok(on) if on.iter().any(|on| on == name) => Sharing::On,
                        Ok(_) => Sharing::Off,
                        Err(why) => Sharing::Unknown(why.clone()),
                    },
                })
            })
            .collect(),
        separator: std::path::MAIN_SEPARATOR,
    }
}

/// The names of the folders the user shares with Android now; none while sharing is off.
fn shared_now() -> Result<Vec<String>, String> {
    let mut connector = crate::connector(None)?;
    let starter = crate::default_starter(None);
    let settings = crate::connect(
        &mut *connector,
        starter.as_deref(),
        true,
        Duration::from_secs(10),
    )?
    .settings_wire()
    .map_err(|e| e.to_string())?;
    Ok(if settings.file_sharing {
        settings.shared_folders
    } else {
        Vec::new()
    })
}

/// The folders of the user `dsa` runs as, as the file server finds them.
#[cfg(windows)]
fn user_folders() -> Option<Box<dyn dsx_files::file_share::ShareHost>> {
    let sid = dsx_base::user::current_user_sid().ok()?;
    Some(Box::new(dsx_files::file_share::host::UserFolders::new(
        &sid,
    )))
}

#[cfg(target_os = "linux")]
fn user_folders() -> Option<Box<dyn dsx_files::file_share::ShareHost>> {
    // SAFETY: getuid takes nothing and cannot fail.
    let user = dsx_files::file_share::host::User::from_uid(unsafe { libc::getuid() }).ok()?;
    Some(Box::new(dsx_files::file_share::host::UserFolders::new(
        user,
    )))
}

#[cfg(target_os = "macos")]
fn user_folders() -> Option<Box<dyn dsx_files::file_share::ShareHost>> {
    let home = std::env::var_os("HOME")?;
    Some(Box::new(dsx_files::file_share::host::MacFolders {
        home: home.into(),
    }))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn user_folders() -> Option<Box<dyn dsx_files::file_share::ShareHost>> {
    None
}

#[cfg(windows)]
fn view_root() -> Option<String> {
    Some(dsx_files::guest_view::host::LOCATION.to_string())
}

#[cfg(not(windows))]
fn view_root() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn fr46_shell_takes_a_command_after_two_dashes() {
        assert_eq!(
            parse_shell(&words("--android 17 -- false")).unwrap(),
            ShellArgs {
                android: Some(17),
                command: vec!["false".into()]
            }
        );
        assert_eq!(parse_shell(&[]).unwrap().command, Vec::<String>::new());
        assert_eq!(parse_shell(&words("ls -l")).unwrap().command, ["ls", "-l"]);
        assert!(parse_shell(&words("--android")).is_err());
    }
}
