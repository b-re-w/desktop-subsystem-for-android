//! Linux: a timer of the user's own systemd, which also runs one whose day passed while the computer was off. Without
//! that systemd nothing is asked, and what nobody uses goes as the subsystem is used next.
//!
//! A service of the computer's asks the computer's systemd for one that lasts until the computer is off, as the service
//! may write none of the computer's settings. It starts with the computer, and asks anew then: its note is in a folder
//! that goes with it, in `/run`.

use std::path::PathBuf;
use std::process::Command;

use super::{Run, Whose};
use dsx_files::feature_store::civil;

fn folder() -> Result<PathBuf, String> {
    let own = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = || std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"));
    let config = own.filter(|path| path.is_absolute()).or_else(home);
    let config = config.ok_or("the user has no home folder")?;
    Ok(config.join("systemd/user"))
}

fn systemctl(words: &[&str]) -> Result<(), String> {
    let words = [&["--user"], words].concat();
    run("systemctl", words.iter().copied())
}

fn run<'a>(program: &str, words: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let done = Command::new(program)
        .args(words)
        .output()
        .map_err(|why| format!("{program}: {why}"))?;
    match done.status.success() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&done.stderr).trim().to_owned()),
    }
}

/// A word of a command line as systemd reads it.
fn quoted(word: &str) -> String {
    let word = word.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", word.replace('%', "%%").replace('$', "$$"))
}

fn units(run: &Run) -> [(String, String); 2] {
    let program = run.of.program.display().to_string();
    let words = std::iter::once(&program).chain(&run.of.arguments);
    let line: Vec<String> = words.map(|word| quoted(word)).collect();
    let (year, month, day) = civil(run.day);
    let (name, what) = (&run.of.name, run.of.what);
    [
        (
            format!("{name}.service"),
            format!(
                "[Unit]\nDescription={what}\n[Service]\nType=oneshot\nNice=19\nIOSchedulingClass=idle\nExecStart={}\n",
                line.join(" ")
            ),
        ),
        (
            format!("{name}.timer"),
            format!(
                "[Unit]\nDescription={what}\n[Timer]\nOnCalendar={year:04}-{month:02}-{day:02} 00:00:00 UTC\n\
                 Persistent=true\n[Install]\nWantedBy=timers.target\n"
            ),
        ),
    ]
}

/// What `systemd-run` is told for one of the computer's.
fn computers(run: &Run) -> Vec<String> {
    let (year, month, day) = civil(run.day);
    let own = [
        "--quiet".to_owned(),
        "--collect".to_owned(),
        format!("--unit={}", run.of.name),
        format!("--description={}", run.of.what),
        format!("--on-calendar={year:04}-{month:02}-{day:02} 00:00:00 UTC"),
        "--property=Nice=19".to_owned(),
        "--property=IOSchedulingClass=idle".to_owned(),
        "--".to_owned(),
        run.of.program.display().to_string(),
    ];
    own.into_iter().chain(run.of.arguments.clone()).collect()
}

pub(super) fn ask(run: &Run) -> Result<(), String> {
    let (name, whose) = (&run.of.name, run.of.whose);
    if whose == Whose::Computer {
        // One of an earlier run of the service is in its place.
        forget(name, whose)?;
        let words = computers(run);
        return self::run("systemd-run", words.iter().map(String::as_str));
    }
    let folder = folder()?;
    let at = |why: std::io::Error| format!("{}: {why}", folder.display());
    std::fs::create_dir_all(&folder).map_err(at)?;
    for (unit, text) in units(run) {
        std::fs::write(folder.join(unit), text).map_err(at)?;
    }
    let timer = format!("{name}.timer");
    let done = systemctl(&["daemon-reload"])
        .and_then(|()| systemctl(&["enable", "--quiet", &timer]))
        // One that waits for another day goes by the new one.
        .and_then(|()| systemctl(&["restart", &timer]));
    if done.is_err() {
        let _ = forget(name, whose);
    }
    done
}

pub(super) fn forget(name: &str, whose: Whose) -> Result<(), String> {
    if whose == Whose::Computer {
        // It fails when there is none.
        let timer = format!("{name}.timer");
        let _ = run("systemctl", ["stop", "--quiet", &timer].into_iter());
        return Ok(());
    }
    let folder = folder()?;
    let files = ["timer", "service"].map(|end| folder.join(format!("{name}.{end}")));
    if !files.iter().any(|file| file.exists()) {
        return Ok(());
    }
    // Where no systemd runs its links are all there is.
    let _ = systemctl(&["disable", "--now", "--quiet", &format!("{name}.timer")]);
    let link = folder.join(format!("timers.target.wants/{name}.timer"));
    for file in files.iter().chain([&link]) {
        match std::fs::remove_file(file) {
            Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {why}", file.display()))
            }
            _ => {}
        }
    }
    let _ = systemctl(&["daemon-reload"]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::for_a_test;
    use super::*;

    #[test]
    fn x_fr38_the_timer_is_for_one_day_and_names_the_program_as_it_is() {
        let [(service, runs), (timer, when)] = units(&Run {
            of: &for_a_test("/opt/a b/dsl", &["--state", "/home/a$/100%"], Whose::User),
            day: 20_814,
        });
        assert_eq!((service.as_str(), timer.as_str()), ("a.service", "a.timer"));
        assert!(runs.contains("ExecStart=\"/opt/a b/dsl\" \"--state\" \"/home/a$$/100%%\"\n"));
        assert!(when.contains("OnCalendar=2026-12-27 00:00:00 UTC\nPersistent=true\n"));
    }

    #[test]
    fn x_fr38_a_service_asks_for_one_day_with_the_program_as_it_is() {
        let words = computers(&Run {
            of: &for_a_test("/opt/a b/dsa", &["features", "tidy"], Whose::Computer),
            day: 20_814,
        });
        assert!(words.contains(&"--unit=a".to_owned()));
        assert!(words.contains(&"--on-calendar=2026-12-27 00:00:00 UTC".to_owned()));
        assert!(words.ends_with(&["--", "/opt/a b/dsa", "features", "tidy"].map(str::to_owned)));
    }
}
