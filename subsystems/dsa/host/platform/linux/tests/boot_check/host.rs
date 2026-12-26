//! Android as an installed DSA runs it on this computer, for a check to look at.
//!
//! `.github/scripts/kernel-boot/check-android.sh` installs DSA as the package does, starts
//! Android on the kernel process and runs the checks one after another against that one start,
//! since a start takes longer than most checks do. So a check starts nothing and stops nothing
//! of DSA's: it says what Android has to show, on the service's local API and through adb.
//!
//! `DSA_BOOTED_LOGS` is the folder where the script keeps what the service (`hostd.log`), the
//! window manager (`compositor.log`), the devices (`devices.log`) and Android (`guest.log`)
//! print, from before Android's start. Without it there is no such Android, and a check says
//! that it was skipped, which the script takes for a failure.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dsa_host_core::android_api::SETTINGS_WIRE;
use dsa_host_core::android_settings::AndroidOptionsOf as _;
use dsa_host_core::host_api::HostApiClient;
use dsa_host_core::queue::Bell;
use dsa_host_core::session::SessionState;
use dsa_host_core::tasks::TaskEvent;

use super::adb::Adb;
use super::{lock, FileWrites, Watchdog};

/// How long Android's shell may take to answer adb, and an earlier check's window to go.
const SETTLE: Duration = Duration::from_secs(120);

/// What Android's user controller says once every receiver of the boot's broadcast has run.
const BOOT_DONE: &str = "Finished processing BOOT_COMPLETED";

/// The lines of a file another program writes, from its first on, and each new one as it is
/// written.
#[derive(Default)]
pub struct Followed {
    lines: Mutex<Vec<String>>,
    written: Bell,
}

impl Followed {
    /// Follows `path`, which must exist, for as long as the check runs.
    pub fn file(path: &Path) -> Arc<Followed> {
        Self::follow(path, false)
    }

    /// As [`Followed::file`], but without what is in the file already.
    pub fn file_from_now(path: &Path) -> Arc<Followed> {
        Self::follow(path, true)
    }

    fn follow(path: &Path, from_now: bool) -> Arc<Followed> {
        let followed: Arc<Followed> = Arc::default();
        // Watched before the first read, so nothing is written unseen between the two.
        let writes =
            FileWrites::new(path).unwrap_or_else(|| panic!("{} cannot be watched", path.display()));
        let mut file = std::fs::File::open(path)
            .unwrap_or_else(|why| panic!("{} cannot be read: {why}", path.display()));
        if from_now {
            file.seek(SeekFrom::End(0))
                .unwrap_or_else(|why| panic!("{} has no end: {why}", path.display()));
        }
        let mut rest = Vec::new();
        // What is there already is there when this returns.
        followed.read(&mut file, &mut rest);
        let into = Arc::clone(&followed);
        std::thread::spawn(move || loop {
            writes.wait_until(Instant::now() + Duration::from_secs(3600));
            into.read(&mut file, &mut rest);
        });
        followed
    }

    /// Takes what the file has more, and keeps the start of a line not yet ended in `rest`.
    fn read(&self, file: &mut std::fs::File, rest: &mut Vec<u8>) {
        if file.read_to_end(rest).is_err() {
            return;
        }
        let Some(end) = rest.iter().rposition(|&byte| byte == b'\n') else {
            return;
        };
        let left = rest.split_off(end + 1);
        let whole = std::mem::replace(rest, left);
        lock(&self.lines).extend(String::from_utf8_lossy(&whole).lines().map(str::to_string));
        self.written.ring();
    }

    /// How many lines there are now: where a wait for something to come begins.
    pub fn now(&self) -> usize {
        lock(&self.lines).len()
    }

    /// The lines from the one numbered `from` on.
    pub fn since(&self, from: usize) -> Vec<String> {
        lock(&self.lines)[from..].to_vec()
    }

    /// What `find` makes of the first line it knows, from the one numbered `from` on, as soon
    /// as that is written. `None` when none came within `limit`.
    pub fn wait_for<T>(
        &self,
        from: usize,
        limit: Duration,
        mut find: impl FnMut(&str) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + limit;
        let (mut seen, mut at) = (0, from);
        loop {
            {
                let lines = lock(&self.lines);
                while let Some(line) = lines.get(at) {
                    if let Some(found) = find(line) {
                        return Some(found);
                    }
                    at += 1;
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            self.written.wait_until(&mut seen, Some(deadline));
        }
    }
}

impl Deref for Followed {
    type Target = Mutex<Vec<String>>;

    fn deref(&self) -> &Self::Target {
        &self.lines
    }
}

/// The Android a check looks at.
pub struct Booted {
    /// The check's name, which its connections to the service go by.
    pub name: &'static str,
    pub socket: PathBuf,
    pub api: HostApiClient,
    /// Where the check keeps what it read.
    pub dir: PathBuf,
    /// Where the logs of DSA's programs are.
    pub logs: PathBuf,
    /// Android's log, every buffer of it, from its start on.
    pub log: Arc<Followed>,
    pub adb: Adb,
    pub started: Instant,
    _watchdog: Watchdog,
}

impl Booted {
    /// The Android that runs, for the check `name`, which ends within `budget`. `None` when
    /// there is none to look at.
    pub fn attach(name: &'static str, budget: Duration) -> Option<Booted> {
        let Some(logs) = std::env::var_os("DSA_BOOTED_LOGS").map(PathBuf::from) else {
            eprintln!("skipped: DSA_BOOTED_LOGS names no logs of an Android that runs");
            return None;
        };
        let watchdog = Watchdog::start(name, budget);
        let dir = logs.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = PathBuf::from(dsa_host_linux::config::DEFAULT_SOCKET);
        let log = Followed::file(&logs.join("guest.log"));
        let mut api = super::client(&socket, name, Duration::from_secs(30));
        let port = api
            .settings(&SETTINGS_WIRE)
            .expect("reading the settings")
            .settings
            .android()
            .adb_port;
        let booted = Booted {
            name,
            api,
            dir,
            logs,
            log,
            adb: Adb::at(port),
            started: Instant::now(),
            _watchdog: watchdog,
            socket,
        };
        if let Err(why) = booted.ready() {
            booted.fail(why);
        }
        Some(booted)
    }

    /// Android runs, its shell answers, and no window of an earlier check is open.
    fn ready(&self) -> Result<(), String> {
        let until = Instant::now() + SETTLE;
        let mut status = self
            .client()
            .watch_status()
            .map_err(|why| format!("reading the status: {why}"))?;
        loop {
            let state = status
                .next_status(until)
                .map_err(|why| format!("Android is not up: {why}"))?
                .state;
            match state {
                SessionState::Active | SessionState::Dozing => break,
                SessionState::Stopped => return Err("Android does not run".into()),
                _ => {}
            }
        }
        self.adb.connect(SETTLE)?;
        self.close_windows(SETTLE)
    }

    /// Closes every window Android has open, and returns once they are gone.
    pub fn close_windows(&self, limit: Duration) -> Result<(), String> {
        let until = Instant::now() + limit;
        let mut tasks = self
            .client()
            .watch_tasks()
            .map_err(|why| format!("watching the tasks: {why}"))?;
        let mut open: Vec<i32> = tasks.current().tasks.iter().map(|t| t.task_id).collect();
        let mut api = self.client();
        for &task in &open {
            api.close_task(task)
                .map_err(|why| format!("closing task {task}: {why}"))?;
        }
        while !open.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!(
                    "the windows of tasks {open:?} did not close within {} s",
                    limit.as_secs()
                ));
            }
            if let Some(TaskEvent::Removed { task_id }) = tasks
                .next(left)
                .map_err(|why| format!("the watch on the tasks ended: {why}"))?
            {
                open.retain(|&task| task != task_id);
            }
        }
        Ok(())
    }

    /// Another connection to the service.
    pub fn client(&self) -> HostApiClient {
        super::client(&self.socket, self.name, Duration::from_secs(10))
    }

    /// Returns once Android's log has all that was logged before this call: a line of its own,
    /// written last, has come.
    pub fn log_is_complete(&self) -> Result<(), String> {
        let from = self.log.now();
        let line = format!(
            "{} looked {} ms in",
            self.name,
            self.started.elapsed().as_millis()
        );
        self.adb.shell(&format!("log -t dsa-check '{line}'"))?;
        self.log
            .wait_for(from, SETTLE, |said| said.contains(&line).then_some(()))
            .ok_or_else(|| "Android's log stopped coming".to_string())
    }

    /// Returns once every program has handled the broadcasts Android sent before this call,
    /// such as that an app was installed or that the start is complete.
    pub fn broadcasts_are_handled(&self, limit: Duration) -> Result<(), String> {
        self.adb
            .shell_for(
                "am wait-for-broadcast-barrier --flush-broadcast-loopers",
                limit,
            )
            .map(drop)
    }

    /// Returns once the boot's own work is over: the last receiver of the boot's broadcast has
    /// run. The service calls Android up well before that, and until then system_server and the
    /// apps that start for the broadcast keep the processors, so an app may answer seconds late.
    pub fn boot_is_over(&self, limit: Duration) -> Result<(), String> {
        self.log
            .wait_for(0, limit, |line| line.contains(BOOT_DONE).then_some(()))
            .ok_or_else(|| {
                format!(
                    "Android did not finish processing its boot within {} s",
                    limit.as_secs()
                )
            })
    }

    /// What the kernel, Android's init and the devices in the kernel's process print, from the
    /// kernel's start on.
    pub fn console(&self) -> Arc<Followed> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        Followed::file(&home.join(".local/share/dsa/logs/android-console.log"))
    }

    /// How the next programs that ask for root are answered: `approve`, `deny`, or not at all.
    /// `DSA_ROOT_APPROVER` names the folder where the service, as the script configured it,
    /// looks for the answer in place of a prompt on the desktop, and writes down each request.
    /// Only root may write there, since who can answer can have root.
    pub fn answer_root_requests(&self, answer: Option<&str>) -> Result<(), String> {
        let file = root_approver()?.join("answer");
        let file = file.display();
        run_as_admin(&match answer {
            Some(answer) => format!("printf {answer} > {file}"),
            None => format!("rm -f {file}"),
        })
        .map(drop)
    }

    /// The requests for root the service was asked for so far, oldest first.
    pub fn root_requests(&self) -> Result<Vec<serde_json::Value>, String> {
        match std::fs::read_to_string(root_approver()?.join("requests.jsonl")) {
            Ok(text) => text
                .lines()
                .map(|line| serde_json::from_str(line).map_err(|why| why.to_string()))
                .collect(),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(why) => Err(format!("reading the requests for root: {why}")),
        }
    }

    /// Fails the check with what DSA's programs printed and the last lines of Android's log.
    pub fn fail(&self, why: String) -> ! {
        let tail = |text: &str| {
            let lines: Vec<&str> = text.lines().collect();
            lines[lines.len().saturating_sub(200)..].join("\n")
        };
        let said =
            |name: &str| tail(&std::fs::read_to_string(self.logs.join(name)).unwrap_or_default());
        // The lock is let go before the panic, so the thread that reads the log does not find
        // it poisoned.
        let guest = {
            let log = lock(&self.log);
            log[log.len().saturating_sub(200)..].join("\n")
        };
        panic!(
            "{why}\n--- the service's last lines ---\n{}\n--- the devices' last lines ---\n{}\n--- the last lines of Android's log ---\n{guest}",
            said("hostd.log"),
            said("devices.log"),
        )
    }
}

fn root_approver() -> Result<PathBuf, String> {
    std::env::var_os("DSA_ROOT_APPROVER")
        .map(PathBuf::from)
        .ok_or_else(|| "DSA_ROOT_APPROVER names no folder of answers for root".into())
}

/// What `script` prints, run by the shell as this computer's administrator (`sudo` without a
/// password, as CI's runners have it).
pub fn run_as_admin(script: &str) -> Result<String, String> {
    let output = Command::new("sudo")
        .args(["-n", "sh", "-c", script])
        .output()
        .map_err(|why| format!("sudo: {why}"))?;
    if !output.status.success() {
        return Err(format!(
            "as administrator, {script}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn pr4_a_followed_file_tells_the_lines_it_had_and_each_one_written_later() {
    use std::io::Write as _;
    let path = std::env::temp_dir().join(format!("dsa-followed-{}.log", std::process::id()));
    std::fs::write(&path, "first\nsecond, not yet").unwrap();
    let followed = Followed::file(&path);
    assert_eq!(followed.since(0), ["first"]);
    let from = followed.now();
    let writer = {
        let path = path.clone();
        std::thread::spawn(move || {
            let mut file = std::fs::File::options().append(true).open(path).unwrap();
            file.write_all(b" ended\nthird\n").unwrap();
        })
    };
    let limit = Duration::from_secs(30);
    let found = followed.wait_for(from, limit, |line| {
        line.strip_prefix("second, ").map(str::to_string)
    });
    assert_eq!(found.as_deref(), Some("not yet ended"));
    assert!(followed
        .wait_for(from, limit, |line| (line == "third").then_some(()))
        .is_some());
    // A line that was there before the wait began is not what the wait is for.
    assert!(followed
        .wait_for(from, Duration::ZERO, |line| (line == "first").then_some(()))
        .is_none());
    writer.join().unwrap();
    let _ = std::fs::remove_file(path);
}
