//! Moving the user's Android to another version from the terminal that asks for it: the
//! profile of an Android version opens a shell in that version, so when another one runs, the
//! user is told what a move does and says yes in that terminal. The move is then chosen, its
//! image waited for, Android restarted into it, and the shell opens.
//!
//! Choosing a version alone (`dsa android use`) does nothing to the Android that runs: its
//! image is downloaded, and it boots at Android's next start, or once no app window is open.
//! Restarting now is what closes the open app windows, so the question says so.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use dsa_host_core::host_api::{
    ClientError, HostApiClient, ShellReply, StatusNews, StatusStream, UNTIL_CLOSED,
};
use dsa_host_core::session::SessionState;
use dsa_host_core::terminal::ShellSpec;
use dsa_host_core::update::versions::{Channel, VersionReport};
use dsa_transport::{Connector, TransportError};

/// The word that agrees to a move that erases data; a plain yes does not.
pub const ERASE_WORD: &str = "erase";

/// Who answers in the terminal.
pub trait Person {
    /// Asks `question` and returns the line typed, or `None` when the input has ended.
    fn ask(&mut self, question: &str) -> Option<String>;
    fn say(&mut self, text: &str);
    /// News that replaces the news before it, as a download's percentage does.
    fn progress(&mut self, text: &str);
}

/// Chooses the version as an administrator (its major, and whether data may be erased), where
/// the version is the whole computer's.
pub type AsAdministrator<'a> = &'a mut dyn FnMut(u32, bool) -> Result<(), String>;

/// Makes sure the caller's Android runs version `wanted`: moves it there when `person` agrees.
/// Without a person (no terminal) it changes nothing and says which commands move it. `limit`
/// bounds the restart; a download takes as long as it takes, with its progress shown.
pub fn run_version(
    connector: &mut dyn Connector,
    client: &mut HostApiClient,
    wanted: u32,
    person: Option<&mut dyn Person>,
    as_administrator: AsAdministrator<'_>,
    limit: Duration,
) -> Result<(), String> {
    let report = client.android_versions().map_err(|e| e.to_string())?;
    let runs = running_major(connector, &report)?;
    if runs == Some(wanted) {
        return Ok(());
    }
    if !report.supported_majors.contains(&wanted) {
        let supported: Vec<String> = report.supported_majors.iter().map(u32::to_string).collect();
        return Err(format!(
            "this DSA has Android {}, not Android {wanted}",
            supported.join(" and ")
        ));
    }
    let now = match runs {
        Some(major) => format!("your DSA runs Android {major}"),
        None => "no Android is installed yet".to_string(),
    };
    let Some(person) = person else {
        return Err(format!(
            "{now}; `dsa android use {wanted}` moves it to Android {wanted}, and \
             `dsa android restart` restarts it into that version now, which closes its open app \
             windows"
        ));
    };
    let older = runs.is_some_and(|major| wanted < major);
    let chosen = report.target_major == wanted;
    // An installation still waiting for its first image, the one asked for, loses nothing.
    if runs.is_some() || !chosen {
        ask_to_move(person, &now, wanted, runs, older)?;
    }
    if !chosen {
        match client.use_android_version(Channel::Major(wanted), older) {
            Ok(_) => {}
            Err(why) if why.not_allowed() => as_administrator(wanted, older)?,
            Err(why) if why.data_would_be_lost() => {
                return Err(format!(
                    "{}\nRun dsa android use {wanted} --erase-data to move.",
                    crate::OLDER_ANDROID_WARNING
                ))
            }
            Err(why) => return Err(why.to_string()),
        }
    }
    wait_for_image(connector, client, wanted, person)?;
    restart(connector, client, person, limit)?;
    let report = client.android_versions().map_err(|e| e.to_string())?;
    if report.android_major != wanted {
        return Err(format!(
            "Android {wanted} did not start here, so Android {} is back{}",
            report.android_major,
            report
                .notice
                .map(|notice| format!(": {notice}"))
                .unwrap_or_default()
        ));
    }
    Ok(())
}

/// Tells what a move does and asks for it; an error is the user's no.
fn ask_to_move(
    person: &mut dyn Person,
    now: &str,
    wanted: u32,
    runs: Option<u32>,
    older: bool,
) -> Result<(), String> {
    person.say(&format!(
        "This opens Android {wanted}, but {now}. Moving restarts Android, which closes its open \
         app windows. Android {wanted} is downloaded first when this computer does not have it."
    ));
    if cfg!(windows) {
        person.say(
            "Every user of this computer runs the same Android version, so it changes for all \
             of them.",
        );
    }
    let agreed = if older {
        person.say(crate::OLDER_ANDROID_WARNING);
        person
            .ask(&format!(
                "Type {ERASE_WORD} to erase that data and move to Android {wanted}: "
            ))
            .is_some_and(|line| line.trim().eq_ignore_ascii_case(ERASE_WORD))
    } else {
        person
            .ask(&format!("Move to Android {wanted} now? [y/N] "))
            .is_some_and(|line| {
                let line = line.trim();
                line.eq_ignore_ascii_case("y") || line.eq_ignore_ascii_case("yes")
            })
    };
    if agreed {
        return Ok(());
    }
    Err(match runs {
        Some(major) => format!("nothing was changed; Android {major} stays"),
        None => "nothing was changed".into(),
    })
}

/// The major version the caller's Android runs, or starts with when it is stopped. `None`
/// when no image is installed. The service knows the image the next start boots; while a
/// newer one waits for a restart, the running Android itself is asked.
fn running_major(
    connector: &mut dyn Connector,
    report: &VersionReport,
) -> Result<Option<u32>, String> {
    if report.restart_pending.is_none() {
        return Ok(report.has_image().then_some(report.android_major));
    }
    let mut shell = HostApiClient::connect(connector, &crate::build(), Duration::from_secs(10))
        .and_then(|client| {
            client.open_shell(&ShellSpec {
                command: vec!["getprop".into(), "ro.build.version.release".into()],
                rows: 0,
                cols: 0,
                pty: false,
            })
        })
        .map_err(|e| format!("the version Android runs cannot be read: {e}"))?;
    let mut said = Vec::new();
    loop {
        match shell.reply() {
            Ok(ShellReply::Output { data, stderr }) => {
                if !stderr {
                    said.extend(data);
                }
            }
            Ok(ShellReply::Exited { .. }) => break,
            Err(why) => return Err(format!("the version Android runs cannot be read: {why}")),
        }
    }
    let text = String::from_utf8_lossy(&said);
    text.trim()
        .split('.')
        .next()
        .and_then(|major| major.parse().ok())
        .map(Some)
        .ok_or_else(|| format!("Android says its version is {:?}", text.trim()))
}

/// Waits until the image of `wanted` is the one Android starts from, showing how its download
/// goes. The service tells each change; nothing asks on a timer. Ctrl+C ends the wait, and the
/// download goes on.
fn wait_for_image(
    connector: &mut dyn Connector,
    client: &mut HostApiClient,
    wanted: u32,
    person: &mut dyn Person,
) -> Result<(), String> {
    // Opened before the first look, so a change made meanwhile is told.
    let mut watch = crate::status_watch(connector).map_err(|e| e.to_string())?;
    let mut shown = None;
    loop {
        let report = client.android_versions().map_err(|e| e.to_string())?;
        if report.android_major == wanted {
            return Ok(());
        }
        if report.target_major != wanted {
            return Err(format!(
                "Android {} was chosen meanwhile, so this move to Android {wanted} stops",
                report.target_major
            ));
        }
        if report.notice != shown {
            if let Some(notice) = &report.notice {
                person.progress(notice);
            }
            shown = report.notice;
        }
        watch
            .next(UNTIL_CLOSED)
            .map_err(|why| format!("the service went away while Android {wanted} came: {why}"))?;
    }
}

/// Restarts a running Android into the image that waits for it, and waits until it runs
/// again. A stopped one starts from the image when the shell opens.
fn restart(
    connector: &mut dyn Connector,
    client: &mut HostApiClient,
    person: &mut dyn Person,
    limit: Duration,
) -> Result<(), String> {
    // Opened before the restart is asked for, so the watch sees Android go down.
    let mut watch = crate::status_watch(connector).map_err(|e| e.to_string())?;
    match client.restart_for_update() {
        Ok((Some(_), detail)) => {
            person.say(&detail);
            wait_for_restart(&mut watch, limit)
        }
        Ok((None, _)) => Ok(()),
        // The service is restarting it already: it does so by itself once no app window is
        // open.
        Err(why) => wait_for_restart(&mut watch, limit).map_err(|_| why.to_string()),
    }
}

fn wait_for_restart(watch: &mut StatusStream, limit: Duration) -> Result<(), String> {
    let deadline = Instant::now() + limit;
    let mut went_down = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let state = match watch.next(left) {
            Ok(Some(StatusNews::Status(now))) => now.state,
            Ok(Some(_)) => continue,
            Ok(None) | Err(ClientError::Transport(TransportError::Timeout)) => {
                return Err(format!(
                    "Android has not restarted after {} seconds",
                    limit.as_secs()
                ))
            }
            Err(why) => return Err(why.to_string()),
        };
        match state {
            SessionState::Active | SessionState::Dozing if went_down => return Ok(()),
            SessionState::Active | SessionState::Dozing | SessionState::Frozen => {}
            SessionState::Stalled if went_down => {
                return Err("Android did not finish starting; dsa status says why".into())
            }
            _ => went_down = true,
        }
    }
}

/// The person at this terminal, when standard input and output are one.
pub struct TerminalPerson {
    /// How many columns the news shown last takes, for the next to cover.
    progress: usize,
}

impl TerminalPerson {
    pub fn here() -> Option<TerminalPerson> {
        (std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
            .then_some(TerminalPerson { progress: 0 })
    }

    fn end_progress(&mut self) {
        if std::mem::take(&mut self.progress) > 0 {
            println!();
        }
    }
}

impl Person for TerminalPerson {
    fn ask(&mut self, question: &str) -> Option<String> {
        self.end_progress();
        print!("{question}");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        match std::io::stdin().read_line(&mut line) {
            Ok(read) if read > 0 => Some(line),
            _ => None,
        }
    }

    fn say(&mut self, text: &str) {
        self.end_progress();
        println!("{text}");
    }

    fn progress(&mut self, text: &str) {
        // One line of the terminal: a longer one would wrap and could not be written over.
        let columns = dsx_process::console::size().map_or(80, |(_, cols)| usize::from(cols));
        let line: String = text
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(columns.saturating_sub(1))
            .collect();
        let length = line.chars().count();
        print!(
            "\r{line}{}",
            " ".repeat(self.progress.saturating_sub(length))
        );
        let _ = std::io::stdout().flush();
        self.progress = length;
    }
}

impl Drop for TerminalPerson {
    fn drop(&mut self) {
        self.end_progress();
    }
}

/// Chooses the version with an administrator's permission, which Windows asks the user for.
#[cfg(windows)]
pub fn as_administrator(major: u32, erase_data: bool) -> Result<(), String> {
    use dsa_host_windows::portable::{run_elevated, Elevated};
    let command = format!(
        "android use {major}{}",
        if erase_data { " --erase-data" } else { "" }
    );
    match run_elevated(&command)? {
        Elevated::Ended(0) => Ok(()),
        Elevated::Ended(_) => Err(format!(
            "Android {major} was not chosen; run `dsa {command}` in an administrator's terminal \
             to see why"
        )),
        Elevated::Refused => Err(format!(
            "choosing Android {major} takes an administrator's permission, which was not given; \
             nothing was changed"
        )),
    }
}

#[cfg(not(windows))]
pub fn as_administrator(major: u32, erase_data: bool) -> Result<(), String> {
    let _ = erase_data;
    Err(format!(
        "only an administrator can choose Android {major} on this computer; nothing was changed"
    ))
}
