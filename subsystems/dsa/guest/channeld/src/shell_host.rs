//! The guest side of the host's terminal: the shells `dsa shell` opens.
//!
//! The host asks for a shell over the control channel (`ShellOpen`), never through adb. The
//! daemon runs as the system user, which cannot become the shell user, so it has init start
//! the shell host (`dsa-channeld --shell-host`, as the shell user) only while the
//! host has a shell open, by setting [`PROPERTY`]:
//!
//! 1. The daemon opens its abstract socket [`SOCKET_NAME`] first, then sets the property, and
//!    waits for the shell host to connect; one that is not the shell user is refused. Listening before
//!    asking means the shell host never finds the socket missing, and nothing waits on a timer.
//! 2. The daemon passes the host's shell messages to the shell host as they are, and the
//!    shell host's (`ShellOutput`, `ShellExited`) to the host, each a control channel envelope
//!    in a [`su_wire`] frame.
//! 3. Once the last shell has ended, the daemon closes the connection and sets the property
//!    back, so init stops the shell host and nothing stays resident.
//!
//! init gives the shell host the shell user (uid 2000), adb shell's groups and Android's shell
//! domain, and each shell it starts inherits them, so nothing here ever holds root. A shell gets a
//! terminal of its own when the host's side is a terminal, sets the terminal's size from the
//! host's window, and passes control characters on unchanged so the terminal makes them the
//! guest's signals. A shell whose host side went away is hung up (`SIGHUP` to its process
//! group).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(target_os = "android")]
use std::os::android::net::SocketAddrExt;
#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt;

use dsa_protocol::control::envelope::Body;
use dsa_protocol::control::{Envelope, ShellExited, ShellOpen, ShellOutput};

use crate::su_packet::peer_uid;
use crate::su_wire::{self, Frame};
use crate::to_host::ToHost;

/// The property init starts the shell host on (1) and stops it on (0).
pub const PROPERTY: &str = "vendor.dsa.shell";

/// The daemon's abstract socket the shell host connects to.
pub const SOCKET_NAME: &[u8] = b"dsa_shell_host";

/// The frame kind that carries one control channel envelope.
const ENVELOPE: u8 = 1;

/// How long the daemon waits for init to start the shell host.
const START_WAIT: Duration = Duration::from_secs(10);

/// The shell user, whom init runs the shell host as.
pub const SHELL_UID: u32 = 2000;

/// The exit code of a shell that could not start.
pub const NOT_STARTED: i32 = 127;

fn envelope_frame(body: Body) -> Frame {
    Frame {
        kind: ENVELOPE,
        payload: dsa_protocol::encode(&Envelope { body: Some(body) }),
    }
}

fn exited(shell_id: u64, exit_code: i32, error: String) -> Body {
    Body::ShellExited(ShellExited {
        shell_id,
        exit_code,
        error,
    })
}

/// Turns the shell host on (`true`) or off; on Android, by setting [`PROPERTY`].
pub type Switch = Box<dyn Fn(bool) -> Result<(), String> + Send + Sync>;

struct Link {
    /// Which connection this is, so the reader of an old one leaves a newer one alone.
    generation: u64,
    stream: UnixStream,
    open: HashSet<u64>,
}

/// The daemon's side: the shells the host has open, through the shell host.
pub struct Terminals {
    to_host: ToHost,
    switch: Switch,
    link: Mutex<Option<Link>>,
    generations: Mutex<u64>,
}

impl Terminals {
    pub fn new(to_host: ToHost, switch: Switch) -> Arc<Terminals> {
        Arc::new(Terminals {
            to_host,
            switch,
            link: Mutex::new(None),
            generations: Mutex::new(0),
        })
    }

    fn send_host(&self, body: Body) {
        let _ = self
            .to_host
            .send(dsa_protocol::encode(&Envelope { body: Some(body) }));
    }

    /// Takes a shell message from the host. Returns false when `body` is no shell's.
    pub fn from_host(self: &Arc<Self>, body: &Body) -> bool {
        let id = match body {
            Body::ShellOpen(open) => open.shell_id,
            Body::ShellInput(m) => m.shell_id,
            Body::ShellResize(m) => m.shell_id,
            Body::ShellClose(m) => m.shell_id,
            _ => return false,
        };
        let mut link = self.link.lock().unwrap_or_else(|e| e.into_inner());
        if let Body::ShellOpen(_) = body {
            if link.is_none() {
                match self.connect() {
                    Ok(new) => *link = Some(new),
                    Err(why) => {
                        drop(link);
                        self.send_host(exited(
                            id,
                            NOT_STARTED,
                            format!("the guest could not start a shell: {why}"),
                        ));
                        return true;
                    }
                }
            }
        }
        let Some(current) = link.as_mut() else {
            return true;
        };
        if !matches!(body, Body::ShellOpen(_)) && !current.open.contains(&id) {
            return true;
        }
        if su_wire::write_frame(&mut current.stream, &envelope_frame(body.clone())).is_err() {
            // The reader sees the connection end and ends every shell on it.
            let _ = current.stream.shutdown(std::net::Shutdown::Both);
            return true;
        }
        if let Body::ShellOpen(_) = body {
            current.open.insert(id);
        }
        true
    }

    /// Listens, has init start the shell host, and waits for it to connect.
    fn connect(self: &Arc<Self>) -> Result<Link, String> {
        let address = SocketAddr::from_abstract_name(SOCKET_NAME).map_err(|e| e.to_string())?;
        let listener = UnixListener::bind_addr(&address).map_err(|e| e.to_string())?;
        (self.switch)(true)?;
        let accepted = accept_within(&listener, START_WAIT);
        let stream = match accepted {
            Ok(stream) => stream,
            Err(why) => {
                let _ = (self.switch)(false);
                return Err(why);
            }
        };
        if peer_uid(stream.as_raw_fd()).map_err(|e| e.to_string())? != SHELL_UID {
            let _ = (self.switch)(false);
            return Err("something other than the shell host connected".into());
        }
        let generation = {
            let mut g = self.generations.lock().unwrap_or_else(|e| e.into_inner());
            *g += 1;
            *g
        };
        let reader = stream.try_clone().map_err(|e| e.to_string())?;
        let terminals = Arc::clone(self);
        std::thread::Builder::new()
            .name("dsa-shell-out".into())
            .spawn(move || terminals.carry_out(reader, generation))
            .map_err(|e| e.to_string())?;
        Ok(Link {
            generation,
            stream,
            open: HashSet::new(),
        })
    }

    /// Passes what the shell host says to the host until the connection ends.
    fn carry_out(&self, mut reader: UnixStream, generation: u64) {
        while let Ok(frame) = su_wire::read_frame(&mut reader) {
            if frame.kind != ENVELOPE {
                continue;
            }
            let body = dsa_protocol::decode(&frame.payload)
                .ok()
                .and_then(|e| e.body);
            let Some(body @ (Body::ShellOutput(_) | Body::ShellExited(_))) = body else {
                continue;
            };
            let _ = self.to_host.send(frame.payload);
            if let Body::ShellExited(gone) = body {
                let mut link = self.link.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(current) = link.as_mut().filter(|l| l.generation == generation) {
                    current.open.remove(&gone.shell_id);
                    if current.open.is_empty() {
                        // The last shell ended: the shell host goes until the next one.
                        let _ = current.stream.shutdown(std::net::Shutdown::Both);
                        *link = None;
                        let _ = (self.switch)(false);
                        return;
                    }
                }
            }
        }
        let mut link = self.link.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(current) = link.take_if(|l| l.generation == generation) {
            for id in current.open {
                self.send_host(exited(
                    id,
                    NOT_STARTED,
                    "the guest's shell host ended".into(),
                ));
            }
            let _ = (self.switch)(false);
        }
    }
}

/// Accepts one connection on `listener`, waiting at most `limit`.
fn accept_within(listener: &UnixListener, limit: Duration) -> Result<UnixStream, String> {
    let mut poll = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: one valid pollfd.
        let ready = unsafe { libc::poll(&mut poll, 1, limit.as_millis() as libc::c_int) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.to_string());
        }
        if ready == 0 {
            return Err(format!(
                "init did not start the shell host within {} seconds",
                limit.as_secs()
            ));
        }
        return listener
            .accept()
            .map(|(stream, _)| stream)
            .map_err(|e| e.to_string());
    }
}

/// One shell the shell host runs.
struct Running {
    pid: u32,
    input: Option<Box<dyn Write + Send>>,
    terminal: Option<File>,
}

type Writer = Arc<Mutex<UnixStream>>;

fn send(writer: &Writer, body: Body) -> io::Result<()> {
    let mut stream = writer.lock().unwrap_or_else(|e| e.into_inner());
    su_wire::write_frame(&mut *stream, &envelope_frame(body))
}

/// `--shell-host`: connects to the daemon and runs the shells it asks for until it goes
/// away, then hangs up the ones still running.
pub fn run() -> io::Result<()> {
    let address = SocketAddr::from_abstract_name(SOCKET_NAME)?;
    let stream = UnixStream::connect_addr(&address)?;
    let writer: Writer = Arc::new(Mutex::new(stream.try_clone()?));
    let running: Arc<Mutex<HashMap<u64, Running>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut reader = stream;
    while let Ok(frame) = su_wire::read_frame(&mut reader) {
        if frame.kind != ENVELOPE {
            continue;
        }
        let Some(body) = dsa_protocol::decode(&frame.payload)
            .ok()
            .and_then(|e| e.body)
        else {
            continue;
        };
        let lock = || running.lock().unwrap_or_else(|e| e.into_inner());
        match body {
            Body::ShellOpen(open) => {
                let id = open.shell_id;
                if let Err(why) = start(open, &writer, &running) {
                    let _ = send(&writer, exited(id, NOT_STARTED, why.to_string()));
                }
            }
            Body::ShellInput(input) => {
                let mut shells = lock();
                if let Some(shell) = shells.get_mut(&input.shell_id) {
                    if let Some(writer) = shell.input.as_mut() {
                        if writer.write_all(&input.data).is_err() {
                            shell.input = None;
                        }
                    }
                }
            }
            Body::ShellResize(size) => {
                if let Some(terminal) = lock().get(&size.shell_id).and_then(|s| s.terminal.as_ref())
                {
                    let _ = set_size(terminal, size.rows, size.cols);
                }
            }
            Body::ShellClose(close) => {
                let mut shells = lock();
                if let Some(shell) = shells.get_mut(&close.shell_id) {
                    if close.hang_up {
                        hang_up(shell.pid);
                    } else if shell.terminal.is_some() {
                        // A terminal's end of input is its EOF character, as a typed Ctrl+D.
                        if let Some(writer) = shell.input.as_mut() {
                            let _ = writer.write_all(&[4]);
                        }
                    } else {
                        shell.input = None;
                    }
                }
            }
            _ => {}
        }
    }
    for shell in running.lock().unwrap_or_else(|e| e.into_inner()).values() {
        hang_up(shell.pid);
    }
    Ok(())
}

fn hang_up(pid: u32) {
    // SAFETY: a signal to the shell's own process group, which it leads (setsid).
    unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGHUP) };
}

fn set_size(terminal: &File, rows: u32, cols: u32) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows.min(u16::MAX.into()) as u16,
        ws_col: cols.min(u16::MAX.into()) as u16,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: a terminal's master and a valid winsize.
    if unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCSWINSZ as _, &size) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn open_terminal() -> io::Result<(File, File)> {
    // SAFETY: posix_openpt takes no pointers and returns a fresh descriptor.
    let fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a new, uniquely owned descriptor.
    let master = unsafe { File::from_raw_fd(fd) };
    // SAFETY: fd is an open terminal master.
    if unsafe { libc::grantpt(fd) } != 0 || unsafe { libc::unlockpt(fd) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut name: [libc::c_char; 256] = [0; 256];
    // SAFETY: name has room and fd is an open terminal master.
    if unsafe { libc::ptsname_r(fd, name.as_mut_ptr(), name.len()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: ptsname_r wrote a NUL-terminated name.
    let path = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }
        .to_str()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "terminal name"))?
        .to_owned();
    use std::os::unix::fs::OpenOptionsExt;
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_CLOEXEC)
        .open(path)?;
    Ok((master, slave))
}

/// The arguments `/system/bin/sh` takes to run `command` as it is, with no shell syntax in
/// between, or none for an interactive shell.
pub fn shell_arguments(command: &[String]) -> Vec<String> {
    if command.is_empty() {
        return Vec::new();
    }
    let mut args = vec!["-c".to_string(), "exec \"$@\"".into(), "sh".into()];
    args.extend(command.iter().cloned());
    args
}

/// The exit code a shell reports for how its child ended: 128 and the signal for a signal.
pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(NOT_STARTED)
}

fn start(
    open: ShellOpen,
    writer: &Writer,
    running: &Arc<Mutex<HashMap<u64, Running>>>,
) -> io::Result<()> {
    let id = open.shell_id;
    let mut shell = Command::new("/system/bin/sh");
    shell.args(shell_arguments(&open.command));
    for (name, _) in std::env::vars_os() {
        if name
            .to_str()
            .is_some_and(|n| n.starts_with("ANDROID_SOCKET_"))
        {
            shell.env_remove(name);
        }
    }
    shell
        .env_remove("LD_PRELOAD")
        .env_remove("LD_LIBRARY_PATH")
        .env("USER", "shell")
        .env("LOGNAME", "shell")
        .env("HOME", "/")
        .env("SHELL", "/system/bin/sh")
        .current_dir("/");
    if std::env::var_os("PATH").is_none_or(|p| p.is_empty()) {
        shell.env(
            "PATH",
            "/product/bin:/apex/com.android.runtime/bin:/apex/com.android.art/bin:/system_ext/bin:/system/bin:/system/xbin:/odm/bin:/vendor/bin:/vendor/xbin",
        );
    }
    let pty = open.pty;
    let mut master = None;
    if pty {
        let (m, slave) = open_terminal()?;
        set_size(&m, open.rows, open.cols)?;
        shell.env("TERM", "xterm-256color");
        shell.stdin(Stdio::from(slave.try_clone()?));
        shell.stdout(Stdio::from(slave.try_clone()?));
        shell.stderr(Stdio::from(slave));
        master = Some(m);
    } else {
        shell
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        shell.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if pty && libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let reader = master.as_ref().map(File::try_clone).transpose()?;
    let mut child = shell.spawn()?;
    // The terminal's other end stays only with the shell, so its end reaches the reader.
    drop(shell);
    let mut pumps = Vec::new();
    let input: Box<dyn Write + Send> = match (master.as_ref(), reader) {
        (Some(m), Some(reader)) => {
            pumps.push(pump(reader, id, false, writer.clone()));
            Box::new(m.try_clone()?)
        }
        _ => {
            pumps.push(pump(
                child.stdout.take().unwrap(),
                id,
                false,
                writer.clone(),
            ));
            pumps.push(pump(child.stderr.take().unwrap(), id, true, writer.clone()));
            Box::new(child.stdin.take().unwrap())
        }
    };
    let pid = child.id();
    running.lock().unwrap_or_else(|e| e.into_inner()).insert(
        id,
        Running {
            pid,
            input: Some(input),
            terminal: master,
        },
    );
    let (writer, running) = (writer.clone(), Arc::clone(running));
    std::thread::Builder::new()
        .name("dsa-shell-wait".into())
        .spawn(move || {
            let code = child.wait().map(exit_code).unwrap_or(NOT_STARTED);
            // Its input goes with it, so a terminal's reader sees the end.
            let gone = running
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            drop(gone);
            for pump in pumps {
                let _ = pump.join();
            }
            let _ = send(&writer, exited(id, code, String::new()));
        })?;
    Ok(())
}

fn pump(
    mut source: impl Read + Send + 'static,
    shell_id: u64,
    stderr: bool,
    writer: Writer,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match source.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let body = Body::ShellOutput(ShellOutput {
                        shell_id,
                        data: buf[..n].to_vec(),
                        stderr,
                    });
                    if send(&writer, body).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // A terminal whose every other end has closed reads as an error (EIO).
                Err(_) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr46_a_command_runs_as_it_is_without_shell_syntax() {
        assert!(shell_arguments(&[]).is_empty());
        assert_eq!(
            shell_arguments(&["false".into()]),
            ["-c", "exec \"$@\"", "sh", "false"]
        );
    }

    #[test]
    fn fr46_the_exit_code_comes_back_unchanged() {
        let status = Command::new("/bin/sh")
            .args(shell_arguments(&["false".into()]))
            .status()
            .unwrap();
        assert_eq!(exit_code(status), 1);
    }

    #[test]
    fn fr46_a_terminal_follows_the_window_size() {
        let (master, _slave) = open_terminal().unwrap();
        set_size(&master, 40, 132).unwrap();
        let mut size: libc::winsize = unsafe { std::mem::zeroed() };
        // SAFETY: a terminal and a valid winsize.
        assert_eq!(
            unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCGWINSZ as _, &mut size) },
            0
        );
        assert_eq!((size.ws_row, size.ws_col), (40, 132));
    }
}
