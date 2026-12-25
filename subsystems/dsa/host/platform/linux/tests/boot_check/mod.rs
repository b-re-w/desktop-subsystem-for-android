//! What the checks of the real image share: the Android they look at ([`host`]), adb to it
//! ([`adb`]), the tools they start, which stop with the check whether it passes, fails or runs
//! out of time, and commands that may not run longer than they are given.
//!
//! The checks run one after another against one Android, so a check that hangs must not take
//! the others with it: one that runs past its time stops what it started and ends.
#![allow(dead_code)] // Each check uses only part of this.

pub mod adb;
pub mod collections;
pub mod host;

use std::io::Read;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The process groups of the programs the checks started that have not been stopped yet.
static GROUPS: Mutex<Vec<libc::pid_t>> = Mutex::new(Vec::new());

/// A program a check started, writing to its log, stopped with its whole process group when
/// dropped.
pub struct Process {
    child: Child,
    pub log: PathBuf,
}

impl Process {
    pub fn spawn(command: &mut Command, log: PathBuf) -> Process {
        let out = std::fs::File::create(&log).unwrap();
        let child = command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .expect("starting a program of the check's");
        groups().push(child.id() as libc::pid_t);
        Process { child, log }
    }

    /// What the program wrote so far.
    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let group = self.child.id() as libc::pid_t;
        kill_group(group);
        let _ = self.child.wait();
        groups().retain(|&g| g != group);
    }
}

/// Sends on `ended` once the child `pid` has ended, heard from the kernel on a thread of its
/// own (`waitid` with `WNOWAIT`, which leaves the child to be reaped by its `Child`). The
/// thread ends with the child, however it ends.
fn tell_end(pid: u32, ended: mpsc::Sender<()>) {
    std::thread::spawn(move || {
        loop {
            // SAFETY: a zeroed siginfo_t is valid for waitid to fill.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: waits on this process's own child without reaping it.
            let waited = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            if waited == 0
                || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
            {
                break;
            }
        }
        let _ = ended.send(());
    });
}

fn groups() -> MutexGuard<'static, Vec<libc::pid_t>> {
    GROUPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends SIGKILL to every process left in the process group `group`.
fn kill_group(group: libc::pid_t) {
    // SAFETY: kill with a negated process group ID, which names that group, and a constant
    // signal; the group is one a check made for a program of its own.
    unsafe {
        libc::kill(-group, libc::SIGKILL);
    }
}

/// Ends the check when it runs past `budget`: it says so, stops every program it started,
/// and ends the test process. Dropping the watchdog when the check is done stands it down.
pub struct Watchdog {
    _done: mpsc::Sender<()>,
}

impl Watchdog {
    pub fn start(check: &'static str, budget: Duration) -> Watchdog {
        let (done, wait) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            if let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(budget) {
                for &group in groups().iter() {
                    kill_group(group);
                }
                eprintln!(
                    "{check}: failed: it did not finish within {} s",
                    budget.as_secs()
                );
                std::process::exit(101);
            }
        });
        Watchdog { _done: done }
    }
}

/// The guest log's lines, also after a thread panicked while it held them, so a failing
/// check does not make the thread that reads the log panic on top of it.
pub fn lock(log: &Mutex<Vec<String>>) -> MutexGuard<'_, Vec<String>> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A client of the service's local API on `socket`, calling itself `name`, once the service
/// answers there, within `wait`.
pub fn client(
    socket: &std::path::Path,
    name: &str,
    wait: Duration,
) -> dsa_host_core::host_api::HostApiClient {
    use dsa_host_core::follower::ServiceStarts;
    use dsa_host_core::host_api::HostApiClient;
    let mut connector = dsa_host_unix::socket::UnixLocalConnector {
        path: socket.to_path_buf(),
    };
    let deadline = Instant::now() + wait;
    let mut made = dsa_host_unix::socket_starts::SocketStarts::new(socket.to_path_buf());
    let stop = dsa_transport::Stop::new();
    loop {
        // Armed before the try, so a socket made during it is not missed.
        made.arm();
        match HostApiClient::connect(&mut connector, name, Duration::from_secs(30)) {
            Ok(client) => return client,
            Err(why) if Instant::now() >= deadline => {
                panic!("the service did not answer on {}: {why}", socket.display())
            }
            // The service binds and listens in one call, after removing a socket an earlier
            // run left, so a socket that does not answer is made anew when the service
            // starts, and the kernel says when (as the service's own followers wait).
            Err(_) => {
                made.wait_until(&stop, deadline);
            }
        }
    }
}

/// The writes to a file another program writes (a log), as the kernel reports them
/// (inotify), so a check that waits for a line in it sleeps until the file is written.
pub struct FileWrites(std::os::fd::OwnedFd);

impl FileWrites {
    /// Watches `path`, which must exist. `None` when the kernel cannot watch it.
    pub fn new(path: &std::path::Path) -> Option<FileWrites> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: plain flags.
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: a descriptor just made and owned by nobody else.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: a NUL-terminated path and plain flags.
        let watch =
            unsafe { libc::inotify_add_watch(fd.as_raw_fd(), path.as_ptr(), libc::IN_MODIFY) };
        (watch >= 0).then_some(FileWrites(fd))
    }

    /// Waits until the file is written after the watch began or the last wait returned, or
    /// until `deadline`.
    pub fn wait_until(&self, deadline: Instant) {
        use std::os::fd::AsRawFd;
        let left = deadline.saturating_duration_since(Instant::now());
        let mut ready = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = left.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: one pollfd, owned here.
        if unsafe { libc::poll(&mut ready, 1, millis) } > 0 {
            let mut events = [0u8; 4096];
            // SAFETY: a buffer of the length given; poll said there is something to read, so
            // the read does not block.
            unsafe { libc::read(self.0.as_raw_fd(), events.as_mut_ptr().cast(), events.len()) };
        }
    }
}

/// What a command run with [run_bounded] gave.
pub struct Bounded {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// How it ended, or None when it was stopped.
    pub status: Option<ExitStatus>,
    /// Whether it was stopped because it ran out of time, rather than because it had written
    /// `enough`.
    pub timed_out: bool,
    pub took: Duration,
}

/// Runs `command` until it ends, until it has written `enough` bytes to its standard output,
/// or for `limit` at most, and stops it in the last two cases.
pub fn run_bounded(
    command: &mut Command,
    limit: Duration,
    enough: usize,
) -> Result<Bounded, String> {
    let started = Instant::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|why| format!("starting {:?}: {why}", command.get_program()))?;
    let stdout: Arc<Mutex<Vec<u8>>> = Arc::default();
    let stderr: Arc<Mutex<Vec<u8>>> = Arc::default();
    // Each reader holds a sender and drops it when its pipe closes: the receiver then hears
    // that both are done.
    let (closed, pipes_closed) = mpsc::channel::<()>();
    // Each read, and the command's end, is told here, so the loop below looks again then.
    let (tell, heard) = mpsc::channel::<()>();
    let readers = [
        (
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            Arc::clone(&stdout),
            closed.clone(),
        ),
        (
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            Arc::clone(&stderr),
            closed,
        ),
    ];
    for (pipe, into, closed) in readers {
        let Some(mut pipe) = pipe else { continue };
        let tell = tell.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 64 * 1024];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        into.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .extend_from_slice(&chunk[..n]);
                        let _ = tell.send(());
                    }
                }
            }
            drop(closed);
        });
    }
    tell_end(child.id(), tell);
    let deadline = started + limit;
    let (status, timed_out) = loop {
        if let Ok(Some(status)) = child.try_wait() {
            // What it wrote last may still be in the pipes: read until they close, briefly.
            let _ = pipes_closed.recv_timeout(Duration::from_secs(5));
            break (Some(status), false);
        }
        if stdout.lock().unwrap_or_else(PoisonError::into_inner).len() >= enough {
            break (None, false);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break (None, true);
        }
        if let Err(mpsc::RecvTimeoutError::Disconnected) = heard.recv_timeout(left) {
            // Both pipes closed and the command ended: nothing more can come.
            let status = child.wait().ok();
            let _ = pipes_closed.recv_timeout(Duration::from_secs(5));
            break (status, false);
        }
    };
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
        let _ = pipes_closed.recv_timeout(Duration::from_secs(1));
    }
    let stdout = std::mem::take(&mut *stdout.lock().unwrap_or_else(PoisonError::into_inner));
    let stderr = std::mem::take(&mut *stderr.lock().unwrap_or_else(PoisonError::into_inner));
    Ok(Bounded {
        stdout,
        stderr,
        status,
        timed_out,
        took: started.elapsed(),
    })
}
