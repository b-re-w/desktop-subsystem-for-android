//! A shell of a Linux guest: its terminal, and the threads that wait for what it says.
//!
//! A thread for each of its outputs, and one for its input and its end, sleep until there is
//! something to do, and are gone with the shell. A host that takes nothing more holds the shell up,
//! as a slow terminal does: nothing gathers in between. A shell that takes nothing holds the host's
//! input up in the same way: what waits for it here is at most the window it was started with, and
//! whoever hands it over never sleeps.

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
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

/// The first process of a shell's session. `None` once it ended, when its number may be another's.
type Leader = Arc<Mutex<Option<libc::pid_t>>>;

/// A shell that runs, or ran.
pub struct Shell {
    leader: Leader,
    input: Arc<Input>,
    /// Its terminal, unless it is on pipes.
    terminal: Option<File>,
    ended: JoinHandle<()>,
}

/// What the host sent for the shell's input, on its way to the thread that writes it there.
struct Input {
    now: Mutex<Waiting>,
    /// Can be read once `now` changed.
    changed: File,
    /// The most that may wait.
    window: usize,
}

#[derive(Default)]
struct Waiting {
    bytes: Vec<u8>,
    /// How many bytes the shell has not taken: those above, and those that are being written.
    held: usize,
    /// Nothing comes behind the bytes.
    ended: bool,
    /// The host is gone, and what waits with it.
    gone: bool,
}

impl Input {
    fn new(window: usize) -> io::Result<Input> {
        // SAFETY: takes no pointer and gives a new descriptor.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Input {
            now: Mutex::default(),
            // SAFETY: just made, and nobody else has it.
            changed: unsafe { File::from_raw_fd(fd) },
            window,
        })
    }

    fn change(&self, change: impl FnOnce(&mut Waiting)) {
        change(&mut lock(&self.now));
        let _ = (&self.changed).write(&1u64.to_ne_bytes());
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts `command` as the first process of a session of its own, with a terminal of this many
/// rows and columns, or on pipes. `say` is told what it writes, what it took of its input, and at last
/// how it ended; an error of its hangs the shell up. No more than `window` bytes of input wait.
///
/// The terminal is opened as this process sees it (`/dev/ptmx`), so it is the user's this process
/// is.
pub fn start(
    mut command: Command,
    terminal: Option<(u16, u16)>,
    window: usize,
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
    // A write that finds no room is waited for beside the shell's end and the host's leaving.
    let ready = set_nonblocking(&input);

    let leader: Leader = Arc::new(Mutex::new(Some(child.id() as libc::pid_t)));
    let watched = (|| {
        ready?;
        let process = open_process(&child)?;
        let waiting = Arc::new(Input::new(window)?);
        let (theirs, ends) = UnixStream::pair()?;
        let say: Say = Arc::new(say);
        for (output, stderr) in outputs {
            let (say, leader) = (Arc::clone(&say), Arc::clone(&leader));
            let over = OwnedFd::from(theirs.try_clone()?);
            let read = move || {
                if carry(output, stderr, &over, &say).is_err() {
                    signal(&leader);
                }
                // The end of the last of these says that all was read.
                drop(over);
            };
            thread("dsx-shell-out", read)?;
        }
        Ok((say, process, waiting, ends))
    })();
    let (say, process, waiting, ends) = match watched {
        Ok(watched) => watched,
        Err(why) => {
            signal(&leader);
            let _ = child.wait();
            return Err(why);
        }
    };
    let ended = {
        let (waiting, leader) = (Arc::clone(&waiting), Arc::clone(&leader));
        thread("dsx-shell-in", move || {
            let feed = Feed::new(input, is_terminal, waiting);
            let code = tend(feed, child, process, ends, &leader, &say);
            let _ = say(Said::Exited(code));
        })
    }
    .inspect_err(|_| signal(&leader))?;
    Ok(Shell {
        leader,
        input: waiting,
        terminal: master,
        ended,
    })
}

impl Shell {
    /// Hands over bytes for the shell's input, control characters as they are: its terminal makes
    /// them the guest's signals. It never sleeps: the bytes wait until the shell takes them, which
    /// is said as [`Said::Taken`]. An error means that the host sent more than the window. Bytes
    /// for an input that the shell closed count as taken, as the shell chose.
    pub fn write(&self, data: &[u8]) -> io::Result<()> {
        let mut fits = true;
        self.input.change(|now| {
            fits = now.held + data.len() <= self.input.window;
            if fits {
                now.held += data.len();
                now.bytes.extend_from_slice(data);
            }
        });
        fits.then_some(())
            .ok_or_else(|| io::Error::other("more input came than the shell has room for"))
    }

    /// The host's terminal has another size: so has the shell's, and what runs in it is told.
    pub fn resize(&self, rows: u16, columns: u16) -> io::Result<()> {
        match &self.terminal {
            Some(terminal) => set_size(terminal, rows, columns),
            None => Ok(()),
        }
    }

    /// Nothing more comes for the shell's input.
    pub fn end_input(&self) {
        self.input.change(|now| now.ended = true);
    }

    /// The host is gone: what runs in the shell is told at once, whatever input waits. Its terminal
    /// goes too, which hangs up all that runs in it and leaves nothing to read or to write there.
    pub fn hang_up(&mut self) {
        signal(&self.leader);
        self.terminal = None;
        self.input.change(|now| now.gone = true);
    }

    /// Sleeps until the shell ended and that was said.
    pub fn wait(self) {
        let _ = self.ended.join();
    }
}

/// The shell's input, and what is being written there.
struct Feed {
    /// `None` once it is closed, by the shell or because nothing more comes.
    input: Option<File>,
    is_terminal: bool,
    waiting: Arc<Input>,
    bytes: Vec<u8>,
    written: usize,
    /// Whether the bytes are the host's, which is told that they were taken.
    counted: bool,
    /// How many were taken that nobody was told of.
    untold: usize,
}

impl Feed {
    fn new(input: File, is_terminal: bool, waiting: Arc<Input>) -> Feed {
        Feed {
            input: Some(input),
            is_terminal,
            waiting,
            bytes: Vec::new(),
            written: 0,
            counted: true,
            untold: 0,
        }
    }

    /// The shell's input while something is to be written there, and -1 otherwise.
    fn wanted(&self) -> RawFd {
        match &self.input {
            Some(input) if self.written < self.bytes.len() => input.as_raw_fd(),
            _ => -1,
        }
    }

    /// Takes what waits next. False when nothing does.
    fn next(&mut self) -> bool {
        let mut now = lock(&self.waiting.now);
        self.written = 0;
        self.counted = !now.bytes.is_empty();
        self.bytes = std::mem::take(&mut now.bytes);
        if self.counted {
            return true;
        }
        if std::mem::take(&mut now.ended) {
            if self.is_terminal {
                self.bytes.push(END_OF_INPUT);
                return true;
            }
            self.input = None;
        }
        false
    }

    /// Writes what waits, as far as the shell takes it now, and says how much that was. `lost` is
    /// whether nobody has the other end open.
    fn write(&mut self, lost: bool, say: &Say) -> io::Result<()> {
        loop {
            if self.written == self.bytes.len() && !self.next() {
                return Ok(());
            }
            let left = &self.bytes[self.written..];
            let taken = match &mut self.input {
                // The shell closed it, so what still comes goes nowhere.
                None => left.len(),
                Some(input) => match input.write(left) {
                    Ok(length) if length > 0 => length,
                    Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
                    Err(why) if why.kind() == io::ErrorKind::WouldBlock && !lost => return Ok(()),
                    _ => {
                        self.input = None;
                        continue;
                    }
                },
            };
            self.written += taken;
            if self.counted {
                self.untold += taken;
                self.tell(say)?;
            }
        }
    }

    /// Says what was taken once it is half of the window: whoever sends has the other half then,
    /// so the shell is not left without input while the word is on its way.
    fn tell(&mut self, say: &Say) -> io::Result<()> {
        if self.untold < self.waiting.window.div_ceil(2) {
            return Ok(());
        }
        let taken = std::mem::take(&mut self.untold);
        // Before it is said: the host may answer with as much at once.
        lock(&self.waiting.now).held -= taken;
        say(Said::Taken(taken))
    }
}

/// Feeds the shell and waits for its end and for all it wrote, and gives its exit code.
fn tend(
    mut feed: Feed,
    child: Child,
    process: OwnedFd,
    ends: UnixStream,
    leader: &Leader,
    say: &Say,
) -> i32 {
    let mut child = Some(child);
    let (mut code, mut all_read) = (NOT_STARTED, false);
    while child.is_some() || !all_read {
        let waits = [
            (
                child.as_ref().map_or(-1, |_| process.as_raw_fd()),
                libc::POLLIN,
            ),
            (if all_read { -1 } else { ends.as_raw_fd() }, 0),
            (feed.waiting.changed.as_raw_fd(), libc::POLLIN),
            (feed.wanted(), libc::POLLOUT),
        ];
        let Ok([ended, read, changed, takes]) = poll(waits, -1) else {
            // Nothing can be waited for here any more, so the shell is not kept.
            signal(leader);
            return child.map_or(code, |child| reap(child, leader));
        };
        all_read |= read != 0;
        if ended != 0 {
            if let Some(child) = child.take() {
                code = reap(child, leader);
            }
            // A terminal is not read to its end: what the shell left running may still hold it.
            if feed.is_terminal {
                let _ = ends.shutdown(Shutdown::Write);
            }
        }
        if changed != 0 {
            let _ = (&feed.waiting.changed).read(&mut [0; 8]);
            if lock(&feed.waiting.now).gone {
                feed.input = None;
                let _ = ends.shutdown(Shutdown::Write);
            }
        }
        if changed != 0 || takes != 0 {
            let lost = takes & (libc::POLLHUP | libc::POLLERR) != 0;
            if feed.write(lost, say).is_err() {
                signal(leader);
            }
        }
    }
    code
}

/// `SIGHUP` to the group of processes the shell leads, while it runs.
fn signal(leader: &Mutex<Option<libc::pid_t>>) {
    if let Some(pid) = *lock(leader) {
        // SAFETY: a signal. The process was not waited for yet, so the number is still its own.
        unsafe { libc::kill(-pid, libc::SIGHUP) };
    }
}

/// The exit code of a shell that ended.
fn reap(mut child: Child, leader: &Leader) -> i32 {
    // The process keeps its number until it is waited for, so no signal meets another's.
    let mut leader = lock(leader);
    *leader = None;
    child.wait().map_or(NOT_STARTED, exit_code)
}

/// A descriptor of the shell's process, which can be read once the process has ended.
fn open_process(child: &Child) -> io::Result<OwnedFd> {
    // SAFETY: takes no pointer and gives a new descriptor.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and nobody else has it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

/// The exit code a shell reports for how a program ended: 128 and the signal for a signal.
pub fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(NOT_STARTED)
}

/// Says what comes from `output` until it ends, or, once `over` ended, until nothing waits.
fn carry(mut output: File, stderr: bool, over: &OwnedFd, say: &Say) -> io::Result<()> {
    let mut bytes = [0; 8 << 10];
    let mut left = -1;
    loop {
        let ends = if left == 0 { -1 } else { over.as_raw_fd() };
        let waits = [(output.as_raw_fd(), libc::POLLIN), (ends, libc::POLLIN)];
        let [more, ended] = poll(waits, left)?;
        if more == 0 {
            if left == 0 {
                return Ok(());
            }
            if ended != 0 {
                left = 0;
            }
            continue;
        }
        if ended != 0 {
            left = 0;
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

/// Sleeps until one of these descriptors has what it is waited for, or ended, for `limit`
/// milliseconds at most, and gives what each has. One that is -1 is not waited for.
fn poll<const N: usize>(
    waits: [(RawFd, libc::c_short); N],
    limit: libc::c_int,
) -> io::Result<[libc::c_short; N]> {
    let mut waits = waits.map(|(fd, events)| libc::pollfd {
        fd,
        events,
        revents: 0,
    });
    // SAFETY: a list of this length, which outlives the call.
    while unsafe { libc::poll(waits.as_mut_ptr(), N as libc::nfds_t, limit) } < 0 {
        let why = io::Error::last_os_error();
        if why.kind() != io::ErrorKind::Interrupted {
            return Err(why);
        }
    }
    Ok(waits.map(|wait| wait.revents))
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
    use std::sync::mpsc::{channel, Receiver};

    const WINDOW: usize = 64 << 10;

    fn shell(script: &str, terminal: Option<(u16, u16)>) -> (Shell, Receiver<Said>) {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let (says, hears) = channel();
        let say = move |said| says.send(said).map_err(io::Error::other);
        (start(command, terminal, WINDOW, say).unwrap(), hears)
    }

    /// All it wrote on either output, and its exit code.
    fn heard(hears: &Receiver<Said>) -> (String, String, i32) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            match hears.recv().unwrap() {
                Said::Output { data, stderr } => {
                    if stderr { &mut err } else { &mut out }.extend(data);
                }
                Said::Taken(_) => {}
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
                Said::Taken(_) => {}
                Said::Exited(code) => panic!("ended with {code} after {wrote:?}"),
            }
        }
        wrote
    }

    /// Hears that the shell took `count` bytes, and nothing else.
    fn takes(hears: &Receiver<Said>, mut count: usize) {
        while count > 0 {
            match hears.recv().unwrap() {
                Said::Taken(part) => count -= part,
                said => panic!("the shell said {said:?}"),
            }
        }
    }

    /// Whether the process with this number ends soon.
    fn ends(process: &OwnedFd) -> bool {
        poll([(process.as_raw_fd(), libc::POLLIN)], 20_000).unwrap() != [0]
    }

    fn process(number: &str) -> OwnedFd {
        let number: libc::pid_t = number.trim().parse().unwrap();
        // SAFETY: takes no pointer and gives a new descriptor.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, number, 0) };
        assert!(fd >= 0, "{}", io::Error::last_os_error());
        // SAFETY: just made, and nobody else has it.
        unsafe { OwnedFd::from_raw_fd(fd as RawFd) }
    }

    #[test]
    fn l_fr6_the_two_outputs_and_the_exit_code_come_back_unchanged() {
        let (_shell, hears) = shell("echo out; echo err >&2; exit 7", None);
        assert_eq!(heard(&hears), ("out\n".into(), "err\n".into(), 7));
        let mut command = Command::new("sh");
        command.args(arguments(&["false".into()]));
        let (says, hears) = channel();
        let say = move |said| says.send(said).map_err(io::Error::other);
        let _shell = start(command, None, WINDOW, say).unwrap();
        assert_eq!(heard(&hears).2, 1);
        let (_shell, hears) = shell("kill -TERM $$", None);
        assert_eq!(heard(&hears).2, 128 + libc::SIGTERM);
    }

    #[test]
    fn l_fr6_the_input_reaches_the_shell_to_its_end() {
        let (shell, hears) = shell("wc -c", None);
        // More than the pipe and the window hold. A shell that took less than half of the window since it
        // last said so says nothing, so this sends what there is room for, as the host does.
        let (mut left, mut room) = (5 * WINDOW, WINDOW);
        while left > 0 {
            let now = left.min(room);
            shell.write(&vec![b'a'; now]).unwrap();
            (left, room) = (left - now, room - now);
            while room == 0 {
                match hears.recv().unwrap() {
                    Said::Taken(part) => room += part,
                    said => panic!("the shell said {said:?}"),
                }
            }
        }
        shell.write(b"end").unwrap();
        shell.end_input();
        assert_eq!(heard(&hears).0.trim(), (5 * WINDOW + 3).to_string());
        let (shell, hears) = self::shell("cat", Some((24, 80)));
        shell.end_input();
        assert_eq!(heard(&hears).2, 0);
    }

    #[test]
    fn l_fr6_a_terminal_has_the_hosts_size_and_makes_control_characters_signals() {
        let script = "trap 'stty size' WINCH; trap 'echo stopped; exit 3' INT; stty size; \
                      echo ready; while :; do sleep 1; done";
        let (shell, hears) = shell(script, Some((40, 132)));
        let wrote = until(&hears, "ready");
        assert!(wrote.contains("40 132"), "{wrote:?}");
        shell.resize(50, 100).unwrap();
        until(&hears, "50 100");
        shell.write(&[3]).unwrap();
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
        let (mut shell, hears) = shell("echo ready; sleep 60", Some((24, 80)));
        until(&hears, "ready");
        shell.hang_up();
        assert_eq!(heard(&hears).2, 128 + libc::SIGHUP);
    }

    #[test]
    fn fr46_a_shell_that_takes_no_input_holds_nothing_up_and_is_hung_up() {
        let (mut shell, hears) = shell("sleep 60", None);
        // The first window fills the pipe, and the second waits here.
        shell.write(&[b'a'; WINDOW]).unwrap();
        takes(&hears, WINDOW);
        shell.write(&[b'a'; WINDOW]).unwrap();
        // A host that sends more than it may is refused rather than kept waiting.
        assert!(shell.write(b"a").is_err());
        shell.hang_up();
        assert_eq!(heard(&hears).2, 128 + libc::SIGHUP);
        shell.wait();
    }

    #[test]
    fn fr46_input_for_a_shell_that_closed_it_counts_as_taken() {
        let (shell, hears) = shell("exec <&-; echo closed; sleep 60", None);
        until(&hears, "closed");
        for _ in 0..5 {
            shell.write(&[b'a'; WINDOW]).unwrap();
            takes(&hears, WINDOW);
        }
        let mut shell = shell;
        shell.hang_up();
        shell.wait();
    }

    #[test]
    fn fr46_a_program_that_ignores_the_hang_up_loses_its_terminal() {
        let (mut shell, hears) = shell("trap '' HUP; echo ready; exec cat", Some((24, 80)));
        until(&hears, "ready");
        shell.hang_up();
        heard(&hears);
        shell.wait();
    }

    #[test]
    fn fr46_a_host_that_is_gone_ends_what_a_shell_left_on_its_pipes() {
        let (mut shell, hears) = shell("sleep 60 & echo left; exit 5", None);
        until(&hears, "left");
        shell.hang_up();
        heard(&hears);
        shell.wait();
    }

    #[test]
    fn fr46_a_host_that_reads_no_output_slows_the_shell_and_nothing_else() {
        let (says, hears) = channel();
        let (lets, waits) = channel::<()>();
        let waits = Mutex::new(waits);
        // The host's connection is full from the first output on, until it is gone.
        let say = move |said| {
            let is_output = matches!(said, Said::Output { .. });
            says.send(said).map_err(io::Error::other)?;
            match is_output {
                true => lock(&waits).recv().map_err(io::Error::other),
                false => Ok(()),
            }
        };
        let mut command = Command::new("sh");
        command.args(["-c", "echo $$; read go; exec yes"]);
        let mut shell = start(command, Some((24, 80)), WINDOW, say).unwrap();
        let Said::Output { data, .. } = hears.recv().unwrap() else {
            panic!("the shell did not say its number");
        };
        let process = process(&String::from_utf8(data).unwrap());
        lets.send(()).unwrap();
        shell.write(b"go\n").unwrap();
        // One output is on its way, and no more is read of the program that writes without end.
        assert!(matches!(hears.recv(), Ok(Said::Output { .. })));
        shell.resize(50, 132).unwrap();
        shell.write(b"more").unwrap();
        assert!(hears.try_recv().is_err());
        shell.hang_up();
        assert!(ends(&process));
        assert!(hears.try_recv().is_err());
        drop(lets);
        shell.wait();
    }
}
