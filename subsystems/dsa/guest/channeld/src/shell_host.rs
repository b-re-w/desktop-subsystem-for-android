//! The guest side of the host's terminal: the shells `dsa shell` opens.
//!
//! The host asks for a shell over the control channel (`ShellOpen`), never through adb. The
//! daemon runs as the system user, which cannot become the shell user, so it has init start
//! the shell host (`dsa-channeld --shell-host`, as the shell user) only while a shell is open,
//! by setting [`PROPERTY`]:
//!
//! 1. For each shell the daemon opens a connection of its own to the host, past the control
//!    channel's handshake, and says which shell it is for with the `ShellOpen` that asked for
//!    it. The bytes of a shell never wait beside another's, nor beside the messages that
//!    Android's windows and input depend on.
//! 2. The daemon sets the property and waits for the shell host to connect to [`SOCKET`]; one
//!    that is not the shell user is refused. init makes that socket for the daemon, with the
//!    label of the shell domain, so the shell host connects within its own domain: the platform
//!    lets no domain of its own connect to one of the vendor's, nor the other way round.
//! 3. The daemon hands the `ShellOpen` and the connection to the shell host, which carries the
//!    shell on it alone from then on: `ShellInput`, `ShellResize` and `ShellClose` from the
//!    host, `ShellOutput`, `ShellInputTaken` and `ShellExited` to it. The connection is always
//!    read: input the shell does not take waits beside it, at most [`SHELL_INPUT_WINDOW`] bytes,
//!    since the host sends no more. So a size is followed whatever input waits, and the end of the
//!    connection hangs the shell up at once.
//! 4. The shell host says when a shell has ended. After the last one the daemon has init stop
//!    it, so nothing stays resident.
//!
//! init gives the shell host the shell user (uid 2000), adb shell's groups and Android's shell
//! domain, and each shell it starts inherits them, so nothing here ever holds root. What a
//! shell is, with a terminal of its own or on pipes, is the shared core's ([`dsx_shell`]).

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dsa_guest_transport::host::{borrowed, framed};
use dsa_protocol::control::envelope::Body;
use dsa_protocol::control::{Envelope, ShellExited, ShellInputTaken, ShellOpen, ShellOutput};
use dsa_protocol::SHELL_INPUT_WINDOW;
use dsa_transport::{Connection, TransportError};
use dsx_files::passing::{Passing, LONGEST};
use dsx_shell::{Said, NOT_STARTED};

use crate::to_host::ToHost;

/// The property init starts the shell host on (1) and stops it on (0).
pub const PROPERTY: &str = "vendor.dsa.shell";

/// The socket the shell host connects to, which init makes for the daemon.
pub const SOCKET: &str = "/dev/socket/dsa_shell";

/// The host's port for the shells' connections, where the guest's kernel has no device for it.
pub const SHELL_PORT: u32 = 5002;

/// How long the daemon waits for init to start the shell host, and to stop it.
const INIT_WAIT: Duration = Duration::from_secs(10);

/// The shell user, whom init runs the shell host as.
pub const SHELL_UID: u32 = 2000;

/// What runs every shell.
#[cfg(target_os = "android")]
const SHELL: &str = "/system/bin/sh";
#[cfg(not(target_os = "android"))]
const SHELL: &str = "/bin/sh";

fn frame(body: Body) -> Vec<u8> {
    dsa_protocol::encode(&Envelope { body: Some(body) })
}

fn body(frame: &[u8]) -> Option<Body> {
    dsa_protocol::decode(frame).ok()?.body
}

fn exited(shell_id: u64, exit_code: i32, error: String) -> Vec<u8> {
    frame(Body::ShellExited(ShellExited {
        shell_id,
        exit_code,
        error,
    }))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sleeps until the host has closed the connection, which it does once it has all of it.
fn wait_until_closed(host: &mut dyn Connection) {
    while matches!(host.recv(None), Ok(_) | Err(TransportError::Timeout)) {}
}

/// The daemon's end of [`SOCKET`], which init passed to this program. It is taken once.
pub fn listener() -> Result<UnixListener, String> {
    let socket = crate::su_helper::init_fd("dsa_shell")
        .and_then(|fd| {
            // SAFETY: takes no pointer.
            match unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } {
                0 => Ok(fd),
                _ => Err(io::Error::last_os_error()),
            }
        })
        .map_err(|why| why.to_string())?;
    // SAFETY: init opened it for this program, and nothing else here takes it.
    let listener = unsafe { UnixListener::from_raw_fd(socket) };
    // SAFETY: a socket that init has bound.
    match unsafe { libc::listen(listener.as_raw_fd(), 4) } {
        0 => Ok(listener),
        _ => Err(io::Error::last_os_error().to_string()),
    }
}

/// Turns the shell host on (`true`) or off; on Android, by setting [`PROPERTY`].
pub type Switch = Box<dyn Fn(bool) -> Result<(), String> + Send + Sync>;

/// Opens a connection to the host for one shell, past the handshake.
pub type Connect = Box<dyn Fn() -> Result<OwnedFd, String> + Send + Sync>;

/// The shell host while it runs.
struct ShellHost {
    /// Which one this is, so the reader of an old one leaves a newer one alone.
    generation: u64,
    stream: UnixStream,
    to: Passing,
    /// Its process, which is waited on when it is stopped.
    process: Option<OwnedFd>,
    /// How many shells it was handed and has not said the end of.
    open: usize,
}

#[derive(Default)]
struct Now {
    generation: u64,
    host: Option<ShellHost>,
}

/// The daemon's side: opens the host's shells through the shell host.
pub struct Terminals {
    to_host: ToHost,
    switch: Switch,
    connect: Connect,
    /// Where the shell host connects, or why there is no such place.
    listener: Result<UnixListener, String>,
    /// The user the shell host has to be.
    user: u32,
    now: Mutex<Now>,
}

impl Terminals {
    pub fn new(
        to_host: ToHost,
        switch: Switch,
        connect: Connect,
        listener: Result<UnixListener, String>,
        user: u32,
    ) -> Arc<Terminals> {
        Arc::new(Terminals {
            to_host,
            switch,
            connect,
            listener,
            user,
            now: Mutex::default(),
        })
    }

    /// Takes a request for a shell from the host, and returns at once: the control channel's
    /// other messages wait for nothing here. Returns false when `body` is no such request.
    pub fn from_host(self: &Arc<Self>, body: &Body) -> bool {
        let Body::ShellOpen(open) = body else {
            return false;
        };
        let (terminals, open, id) = (Arc::clone(self), open.clone(), open.shell_id);
        let opening = std::thread::Builder::new()
            .name("dsa-shell-open".into())
            .spawn(move || terminals.open(open));
        if let Err(why) = opening {
            self.refuse(id, &why.to_string());
        }
        true
    }

    /// Tells the host over the control channel that shell `id` has no connection and gets none.
    fn refuse(&self, id: u64, why: &str) {
        let why = format!("Android could not start a shell: {why}");
        let _ = self.to_host.send(exited(id, NOT_STARTED, why));
    }

    fn open(self: &Arc<Self>, open: ShellOpen) {
        let id = open.shell_id;
        let asked = frame(Body::ShellOpen(open));
        let connected = (self.connect)().and_then(|socket| {
            let mut first = borrowed(&socket).map_err(|why| why.to_string())?;
            first.send(&asked).map_err(|why| why.to_string())?;
            Ok(socket)
        });
        let socket = match connected {
            Ok(socket) => File::from(socket),
            Err(why) => return self.refuse(id, &why),
        };
        // The host has the shell's connection now, so what fails is said there.
        if let Err(why) = self.hand_over(&asked, &socket) {
            let mut host = framed(socket.into());
            let why = format!("Android could not start a shell: {why}");
            if host.send(&exited(id, NOT_STARTED, why)).is_ok() {
                wait_until_closed(&mut *host);
            }
        }
    }

    /// Hands a shell and its connection to the shell host, which is started for the first one.
    fn hand_over(self: &Arc<Self>, asked: &[u8], socket: &File) -> Result<(), String> {
        if asked.len() > LONGEST {
            return Err("its command is too long".into());
        }
        let mut now = lock(&self.now);
        // One that has just gone takes nothing, and is started again.
        for _ in 0..2 {
            if now.host.is_none() {
                now.generation += 1;
                now.host = Some(self.start(now.generation)?);
            }
            let host = now.host.as_mut().expect("it was just started");
            if host.to.send(asked, Some(socket)).is_ok() {
                host.open += 1;
                return Ok(());
            }
            self.stop(&mut now);
        }
        Err("the program that runs the shells ended".into())
    }

    /// Has init start the shell host, and waits for it to connect.
    fn start(self: &Arc<Self>, generation: u64) -> Result<ShellHost, String> {
        let listener = self.listener.as_ref().map_err(String::clone)?;
        // One that init stopped before it was heard may have left its connection.
        while readable_within(listener, Duration::ZERO).map_err(|e| e.to_string())? {
            listener.accept().map_err(|e| e.to_string())?;
        }
        (self.switch)(true)?;
        let started = accept_within(listener, INIT_WAIT)
            .and_then(|stream| self.greet(stream, generation).map_err(|e| e.to_string()));
        if started.is_err() {
            let _ = (self.switch)(false);
        }
        started
    }

    fn greet(self: &Arc<Self>, stream: UnixStream, generation: u64) -> io::Result<ShellHost> {
        let peer = peer(&stream)?;
        if peer.uid != self.user {
            return Err(io::Error::other(
                "something other than the shell host connected",
            ));
        }
        let (to, mut from) = (stream.try_clone()?, Passing::new(stream.try_clone()?));
        let terminals = Arc::clone(self);
        std::thread::Builder::new()
            .name("dsa-shell-ends".into())
            .spawn(move || {
                // It says nothing but that a shell has ended.
                while matches!(from.receive(), Ok(Some(_))) {
                    if !terminals.one_ended(generation) {
                        return;
                    }
                }
                let mut now = lock(&terminals.now);
                if now
                    .host
                    .as_ref()
                    .is_some_and(|h| h.generation == generation)
                {
                    terminals.stop(&mut now);
                }
            })?;
        Ok(ShellHost {
            generation,
            stream,
            to: Passing::new(to),
            process: open_process(peer.pid).ok(),
            open: 0,
        })
    }

    /// A shell of the shell host has ended. False once that was the last.
    fn one_ended(&self, generation: u64) -> bool {
        let mut now = lock(&self.now);
        let Some(host) = now.host.as_mut().filter(|h| h.generation == generation) else {
            return false;
        };
        host.open = host.open.saturating_sub(1);
        if host.open > 0 {
            return true;
        }
        self.stop(&mut now);
        false
    }

    /// Has init stop the shell host, and sleeps until its process is gone: a service that init
    /// is asked to start while it still ends is started only seconds later.
    fn stop(&self, now: &mut Now) {
        let Some(host) = now.host.take() else {
            return;
        };
        let _ = host.stream.shutdown(std::net::Shutdown::Both);
        let _ = (self.switch)(false);
        if let Some(process) = host.process {
            let _ = readable_within(&process, INIT_WAIT);
        }
    }
}

/// Whether `file` has something to be read within `limit`.
fn readable_within(file: &impl AsRawFd, limit: Duration) -> io::Result<bool> {
    let mut poll = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: one valid pollfd.
        let ready = unsafe { libc::poll(&mut poll, 1, limit.as_millis() as libc::c_int) };
        if ready >= 0 {
            return Ok(ready > 0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Accepts one connection on `listener`, waiting at most `limit`.
fn accept_within(listener: &UnixListener, limit: Duration) -> Result<UnixStream, String> {
    if !readable_within(listener, limit).map_err(|e| e.to_string())? {
        return Err(format!(
            "init did not start the shell host within {} seconds",
            limit.as_secs()
        ));
    }
    let (stream, _) = listener.accept().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Who the kernel says is at the other end.
fn peer(stream: &UnixStream) -> io::Result<libc::ucred> {
    // SAFETY: plain data, for which zero is a value.
    let mut peer: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: SO_PEERCRED writes one ucred into a buffer of the size given.
    let done = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut peer as *mut libc::ucred).cast(),
            &mut length,
        )
    };
    match done {
        0 => Ok(peer),
        _ => Err(io::Error::last_os_error()),
    }
}

/// A descriptor of process `pid`, which can be read once the process has ended.
fn open_process(pid: libc::pid_t) -> io::Result<OwnedFd> {
    // SAFETY: takes no pointer and gives a new descriptor.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and nobody else has it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) })
}

/// `--shell-host`: connects to the daemon at `socket` and runs the shells it hands over, each on
/// its own connection to the host, until the daemon goes away.
pub fn run(socket: &Path) -> io::Result<()> {
    let stream = UnixStream::connect(socket)?;
    let ends = Arc::new(Mutex::new(Passing::new(stream.try_clone()?)));
    let mut daemon = Passing::new(stream);
    while let Some((asked, socket)) = daemon.receive()? {
        let ended = {
            let ends = Arc::clone(&ends);
            // A daemon that is gone hears nothing, and ends this program.
            move || drop(lock(&ends).send(&[], None))
        };
        let (Some(Body::ShellOpen(open)), Some(socket)) = (body(&asked), socket) else {
            ended();
            continue;
        };
        std::thread::Builder::new()
            .name("dsa-shell".into())
            .spawn(move || {
                if let Err(why) = serve(open, socket.into()) {
                    eprintln!("a shell of the host's terminal: {why}");
                }
                ended();
            })?;
    }
    Ok(())
}

/// Runs one shell until it has ended and the host has heard so, or until the host leaves.
fn serve(open: ShellOpen, socket: OwnedFd) -> io::Result<()> {
    let id = open.shell_id;
    let mut host = framed(socket);
    let sender = host
        .try_clone_sender()
        .ok_or_else(|| io::Error::other("the connection cannot send while it receives"))?;
    let sender = Mutex::new(sender);
    let say = move |said| {
        let frame = match said {
            Said::Output { data, stderr } => frame(Body::ShellOutput(ShellOutput {
                shell_id: id,
                data,
                stderr,
            })),
            Said::Taken(count) => frame(Body::ShellInputTaken(ShellInputTaken {
                shell_id: id,
                count: count as u32,
            })),
            Said::Exited(code) => exited(id, code, String::new()),
        };
        lock(&sender).send(&frame).map_err(io::Error::other)
    };
    let cells = |count: u32| u16::try_from(count).unwrap_or(u16::MAX);
    let terminal = open.pty.then(|| (cells(open.rows), cells(open.cols)));
    let mut shell = match dsx_shell::start(command(&open), terminal, SHELL_INPUT_WINDOW, say) {
        Ok(shell) => shell,
        Err(why) => {
            let why = format!("Android could not start a shell: {why}");
            host.send(&exited(id, NOT_STARTED, why))
                .map_err(io::Error::other)?;
            wait_until_closed(&mut *host);
            return Ok(());
        }
    };
    loop {
        let frame = match host.recv(None) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => continue,
            Err(_) => break,
        };
        match body(&frame) {
            Some(Body::ShellInput(input)) => {
                if let Err(why) = shell.write(&input.data) {
                    eprintln!("a shell of the host's terminal is hung up: {why}");
                    break;
                }
            }
            // One that ended meanwhile has no size.
            Some(Body::ShellResize(size)) => {
                let _ = shell.resize(cells(size.rows), cells(size.cols));
            }
            Some(Body::ShellClose(close)) if close.hang_up => break,
            Some(Body::ShellClose(_)) => shell.end_input(),
            _ => {}
        }
    }
    // The host's side left: after the shell's end, or its terminal was closed.
    shell.hang_up();
    // What the shell still writes has nowhere to go, and is told so.
    drop(host);
    shell.wait();
    Ok(())
}

/// The program of a shell, as adb's shell has it.
fn command(open: &ShellOpen) -> Command {
    let mut shell = Command::new(SHELL);
    shell.args(dsx_shell::arguments(&open.command));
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
        .env("SHELL", SHELL)
        .current_dir("/");
    if std::env::var_os("PATH").is_none_or(|p| p.is_empty()) {
        shell.env(
            "PATH",
            "/product/bin:/apex/com.android.runtime/bin:/apex/com.android.art/bin:/system_ext/bin:/system/bin:/system/xbin:/odm/bin:/vendor/bin:/vendor/xbin",
        );
    }
    if open.pty {
        shell.env("TERM", "xterm-256color");
    }
    shell
}
