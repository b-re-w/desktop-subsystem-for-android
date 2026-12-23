//! A shell of a Linux guest: its terminal, and the threads that wait for what it says.
//!
//! A thread for each of its outputs and one for its end sleep until there is something to say, and
//! are gone with the shell. A host that takes nothing more holds the shell up, as a slow terminal
//! does: nothing gathers in between.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use crate::{Said, NOT_STARTED};

/// What a terminal takes as the end of its input, as when Ctrl+D is typed.
const END_OF_INPUT: u8 = 4;

/// Where what a shell says goes. An error means that nobody listens any more.
type Say = Arc<dyn Fn(Said) -> io::Result<()> + Send + Sync>;

/// A shell that runs, or ran.
pub struct Shell {
    /// The first process of its session. `None` once it ended, when its number may be another's.
    leader: Arc<Mutex<Option<libc::pid_t>>>,
    input: Option<File>,
    /// Its terminal, unless it is on pipes.
    terminal: Option<File>,
    ended: JoinHandle<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts `command` as the first process of a session of its own, with a terminal of this many
/// rows and columns, or on pipes. `say` is told what it writes, and at last how it ended; an error
/// of its hangs the shell up.
///
/// The terminal is opened as this process sees it (`/dev/ptmx`), so it is the user's this process
/// is.
pub fn start(
    mut command: Command,
    terminal: Option<(u16, u16)>,
    say: impl Fn(Said) -> io::Result<()> + Send + Sync + 'static,
) -> io::Result<Shell> {
    let is_terminal = terminal.is_some();
    // SAFETY: only calls that may be made between a fork and an exec.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 || (is_terminal && libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0) {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let (input, outputs, master, mut child);
    if let Some((rows, columns)) = terminal {
        let (ours, theirs) = open_terminal()?;
        set_size(&ours, rows, columns)?;
        command.stdin(Stdio::from(theirs.try_clone()?));
        command.stdout(Stdio::from(theirs.try_clone()?));
        command.stderr(Stdio::from(theirs));
        child = command.spawn()?;
        outputs = vec![(ours.try_clone()?, false)];
        input = ours.try_clone()?;
        master = Some(ours);
    } else {
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        child = command.spawn()?;
        let piped = "the shell was started with pipes";
        outputs = vec![
            (file(child.stdout.take().expect(piped)), false),
            (file(child.stderr.take().expect(piped)), true),
        ];
        input = file(child.stdin.take().expect(piped));
        master = None;
    }
    // The terminal's other end stays with the shell alone, so its end reaches the reader.
    drop(command);
    // A write that finds no room is waited for beside the host's leaving.
    let ready = set_nonblocking(&input);

    let leader = Arc::new(Mutex::new(Some(child.id() as libc::pid_t)));
    let watched = (|| {
        ready?;
        let (over, ends) = UnixStream::pair()?;
        let say: Say = Arc::new(say);
        let mut readers = Vec::new();
        for (output, stderr) in outputs {
            let (say, leader) = (Arc::clone(&say), Arc::clone(&leader));
            // A terminal is not read to its end: what the shell left running may still hold it.
            let over = is_terminal.then(|| over.try_clone()).transpose()?;
            let read = move || {
                if carry(output, stderr, over.map(OwnedFd::from), &say).is_err() {
                    signal(&leader);
                }
            };
            readers.push(thread("dsx-shell-out", read)?);
        }
        Ok((say, readers, ends))
    })();
    let (say, readers, ends) = match watched {
        Ok(watched) => watched,
        Err(why) => {
            signal(&leader);
            let _ = child.wait();
            return Err(why);
        }
    };
    let ended = {
        let leader = Arc::clone(&leader);
        thread("dsx-shell-end", move || {
            let code = wait(child, &leader);
            drop(ends);
            for reader in readers {
                let _ = reader.join();
            }
            let _ = say(Said::Exited(code));
        })
    }
    .inspect_err(|_| signal(&leader))?;
    Ok(Shell {
        leader,
        input: Some(input),
        terminal: master,
        ended,
    })
}

impl Shell {
    /// Writes to the shell's input, control characters as they are: its terminal makes them the
    /// guest's signals. It sleeps while the shell takes nothing, but not past the end of `host`,
    /// the connection the bytes came over, which is an error then. Bytes for an input that is
    /// closed already go nowhere, as the shell chose.
    pub fn write(&mut self, mut data: &[u8], host: Option<BorrowedFd<'_>>) -> io::Result<()> {
        let Some(input) = &mut self.input else {
            return Ok(());
        };
        while !data.is_empty() {
            match input.write(data) {
                Ok(0) => break,
                Ok(length) => data = &data[length..],
                Err(why) if why.kind() == io::ErrorKind::Interrupted => {}
                Err(why) if why.kind() == io::ErrorKind::WouldBlock => {
                    let host = host.map_or(-1, |host| host.as_raw_fd());
                    let [_, gone] = poll([(input.as_raw_fd(), libc::POLLOUT), (host, 0)], -1)?;
                    if gone {
                        return Err(io::ErrorKind::ConnectionAborted.into());
                    }
                }
                Err(_) => {
                    self.input = None;
                    break;
                }
            }
        }
        Ok(())
    }

    /// The host's terminal has another size: so has the shell's, and what runs in it is told.
    pub fn resize(&self, rows: u16, columns: u16) -> io::Result<()> {
        match &self.terminal {
            Some(terminal) => set_size(terminal, rows, columns),
            None => Ok(()),
        }
    }

    /// Nothing more comes for the shell's input.
    pub fn end_input(&mut self, host: Option<BorrowedFd<'_>>) -> io::Result<()> {
        if self.terminal.is_some() {
            return self.write(&[END_OF_INPUT], host);
        }
        self.input = None;
        Ok(())
    }

    /// The host's terminal is gone: what runs in the shell is told, as when a terminal's line is
    /// lost.
    pub fn hang_up(&self) {
        signal(&self.leader);
    }

    /// Sleeps until the shell ended and that was said.
    pub fn wait(self) {
        let Shell { input, ended, .. } = self;
        let _ = ended.join();
        drop(input);
    }
}

/// `SIGHUP` to the group of processes the shell leads, while it runs.
fn signal(leader: &Mutex<Option<libc::pid_t>>) {
    if let Some(pid) = *lock(leader) {
        // SAFETY: a signal. The process was not waited for yet, so the number is still its own.
        unsafe { libc::kill(-pid, libc::SIGHUP) };
    }
}

/// Waits for the end of the shell and gives its exit code.
fn wait(mut child: Child, leader: &Mutex<Option<libc::pid_t>>) -> i32 {
    // SAFETY: plain data, which the call fills.
    let mut about: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // The process keeps its number until it is waited for below, so no signal meets another's.
    loop {
        let flags = libc::WEXITED | libc::WNOWAIT;
        // SAFETY: a child of this process, and room for what is said of it.
        let done = unsafe { libc::waitid(libc::P_PID, child.id() as _, &mut about, flags) };
        if done == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    let mut leader = lock(leader);
    *leader = None;
    child.wait().map_or(NOT_STARTED, exit_code)
}

/// The exit code a shell reports for how a program ended: 128 and the signal for a signal.
pub fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(NOT_STARTED)
}

/// Says what comes from `output` until it ends, or, once `over` ended, until nothing waits.
fn carry(mut output: File, stderr: bool, over: Option<OwnedFd>, say: &Say) -> io::Result<()> {
    let mut bytes = [0; 8 << 10];
    let mut left = -1;
    loop {
        if let Some(over) = &over {
            let ends = if left == 0 { -1 } else { over.as_raw_fd() };
            let [more, ended] = poll([(output.as_raw_fd(), libc::POLLIN), (ends, 0)], left)?;
            if ended {
                left = 0;
            }
            if !more {
                if left == 0 && !ended {
                    return Ok(());
                }
                continue;
            }
        }
        match output.read(&mut bytes) {
            Ok(0) => return Ok(()),
            Ok(length) => say(Said::Output {
                data: bytes[..length].to_vec(),
                stderr,
            })?,
            Err(why)
                if matches!(
                    why.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) => {}
            // A terminal whose every other end is closed reads as an error (EIO).
            Err(_) => return Ok(()),
        }
    }
}

/// Whether each descriptor has what it is waited for, or ended. One that is -1 is not waited for.
fn poll(waits: [(RawFd, libc::c_short); 2], limit: libc::c_int) -> io::Result<[bool; 2]> {
    let mut waits = waits.map(|(fd, events)| libc::pollfd {
        fd,
        events,
        revents: 0,
    });
    // SAFETY: a list of two, which outlives the call.
    while unsafe { libc::poll(waits.as_mut_ptr(), 2, limit) } < 0 {
        let why = io::Error::last_os_error();
        if why.kind() != io::ErrorKind::Interrupted {
            return Err(why);
        }
    }
    Ok(waits.map(|wait| wait.revents != 0))
}

fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name.to_owned()).spawn(run)
}

fn file(pipe: impl Into<OwnedFd>) -> File {
    File::from(pipe.into())
}

fn set_nonblocking(file: &File) -> io::Result<()> {
    // SAFETY: an open descriptor and plain values.
    let done = unsafe {
        let flags = libc::fcntl(file.as_raw_fd(), libc::F_GETFL);
        flags >= 0 && libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
    };
    done.then_some(()).ok_or_else(io::Error::last_os_error)
}

fn set_size(terminal: &File, rows: u16, columns: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: a terminal's master and a valid size.
    match unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCSWINSZ as _, &size) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// A new terminal: the end this process keeps, and the end the shell has.
fn open_terminal() -> io::Result<(File, File)> {
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    // SAFETY: takes no pointer and gives a new descriptor.
    let fd = unsafe { libc::posix_openpt(flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and nobody else has it.
    let master = unsafe { File::from_raw_fd(fd) };
    let mut name: [libc::c_char; 256] = [0; 256];
    // SAFETY: an open terminal's master, and room for its name, which ends with a zero.
    let name = unsafe {
        if libc::grantpt(fd) != 0
            || libc::unlockpt(fd) != 0
            || libc::ptsname_r(fd, name.as_mut_ptr(), name.len()) != 0
        {
            return Err(io::Error::last_os_error());
        }
        std::ffi::CStr::from_ptr(name.as_ptr())
    };
    let name = name.to_str().map_err(io::Error::other)?;
    let slave = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(name)?;
    Ok((master, slave))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arguments;
    use std::os::fd::AsFd;
    use std::sync::mpsc::{channel, Receiver};

    fn shell(script: &str, terminal: Option<(u16, u16)>) -> (Shell, Receiver<Said>) {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let (says, hears) = channel();
        let say = move |said| says.send(said).map_err(io::Error::other);
        (start(command, terminal, say).unwrap(), hears)
    }

    /// All it wrote on either output, and its exit code.
    fn heard(hears: &Receiver<Said>) -> (String, String, i32) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            match hears.recv().unwrap() {
                Said::Output { data, stderr } => {
                    if stderr { &mut err } else { &mut out }.extend(data);
                }
                Said::Exited(code) => {
                    let text = |bytes| String::from_utf8(bytes).unwrap();
                    return (text(out), text(err), code);
                }
            }
        }
    }

    /// Waits until the shell wrote `what`, and gives all it wrote until then. What came together
    /// with it is in there too, and is not heard again.
    fn until(hears: &Receiver<Said>, what: &str) -> String {
        let mut wrote = String::new();
        while !wrote.contains(what) {
            match hears.recv().unwrap() {
                Said::Output { data, .. } => wrote.push_str(&String::from_utf8_lossy(&data)),
                Said::Exited(code) => panic!("ended with {code} after {wrote:?}"),
            }
        }
        wrote
    }

    #[test]
    fn l_fr6_the_two_outputs_and_the_exit_code_come_back_unchanged() {
        let (_shell, hears) = shell("echo out; echo err >&2; exit 7", None);
        assert_eq!(heard(&hears), ("out\n".into(), "err\n".into(), 7));
        let mut command = Command::new("sh");
        command.args(arguments(&["false".into()]));
        let (says, hears) = channel();
        let say = move |said| says.send(said).map_err(io::Error::other);
        let _shell = start(command, None, say).unwrap();
        assert_eq!(heard(&hears).2, 1);
        let (_shell, hears) = shell("kill -TERM $$", None);
        assert_eq!(heard(&hears).2, 128 + libc::SIGTERM);
    }

    #[test]
    fn l_fr6_the_input_reaches_the_shell_to_its_end() {
        let (mut shell, hears) = shell("wc -c", None);
        // More than the pipe holds, so the write waits for the shell too.
        shell.write(&[b'a'; 300 << 10], None).unwrap();
        shell.end_input(None).unwrap();
        assert_eq!(heard(&hears).0.trim(), (300 << 10).to_string());
        let (mut shell, hears) = self::shell("cat", Some((24, 80)));
        shell.end_input(None).unwrap();
        assert_eq!(heard(&hears).2, 0);
    }

    #[test]
    fn l_fr6_a_terminal_has_the_hosts_size_and_makes_control_characters_signals() {
        let script = "trap 'stty size' WINCH; trap 'echo stopped; exit 3' INT; stty size; \
                      echo ready; while :; do sleep 1; done";
        let (mut shell, hears) = shell(script, Some((40, 132)));
        let wrote = until(&hears, "ready");
        assert!(wrote.contains("40 132"), "{wrote:?}");
        shell.resize(50, 100).unwrap();
        until(&hears, "50 100");
        shell.write(&[3], None).unwrap();
        let (wrote, _, code) = heard(&hears);
        assert!(wrote.contains("stopped"), "{wrote:?}");
        assert_eq!(code, 3);
    }

    #[test]
    fn l_fr6_what_a_shell_left_in_its_terminal_does_not_keep_it() {
        let (_shell, hears) = shell("trap '' HUP; sleep 60 & echo done", Some((24, 80)));
        let (wrote, _, code) = heard(&hears);
        assert!(wrote.contains("done"), "{wrote:?}");
        assert_eq!(code, 0);
    }

    #[test]
    fn l_fr6_a_host_that_is_gone_hangs_the_shell_up() {
        let (shell, hears) = shell("echo ready; sleep 60", Some((24, 80)));
        until(&hears, "ready");
        shell.hang_up();
        assert_eq!(heard(&hears).2, 128 + libc::SIGHUP);
        // One that waits to write to a shell that takes nothing hears of it too.
        let (mut shell, _hears) = self::shell("sleep 60", None);
        let (ours, theirs) = UnixStream::pair().unwrap();
        let leaves = std::thread::spawn(move || drop(theirs));
        assert!(shell.write(&[b'a'; 1 << 20], Some(ours.as_fd())).is_err());
        leaves.join().unwrap();
        shell.hang_up();
        shell.wait();
    }
}
