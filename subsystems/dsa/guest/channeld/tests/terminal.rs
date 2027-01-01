//! The shells of the host's terminal, from the daemon's side to the shell host's own process.
#![cfg(target_os = "linux")]

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use dsa_guest_channeld::shell_host::Terminals;
use dsa_guest_channeld::to_host::{self, FromGuest};
use dsa_host_core::terminal::{pass, ShellLink};
use dsa_protocol::android;
use dsa_protocol::control::envelope::Body;
use dsa_protocol::control::{Envelope, ShellClose, ShellInput, ShellOpen, ShellResize};
use dsa_protocol::SHELL_INPUT_WINDOW;
use dsa_transport::host_link::framed;
use dsa_transport::{Connection, TransportError};
use dsx_process::console::TerminalInput;
use dsx_process::shell_client::{ShellReply, ShellStream};

const WAIT: Duration = Duration::from_secs(20);

fn frame(body: Body) -> Vec<u8> {
    dsa_protocol::encode(&Envelope { body: Some(body) })
}

fn next(connection: &mut dyn Connection) -> Body {
    let frame = connection.recv(Some(WAIT)).unwrap();
    dsa_protocol::decode(&frame).unwrap().body.unwrap()
}

/// All a shell writes from now on, and its exit code.
fn to_its_end(shell: &mut dyn Connection) -> (Vec<u8>, i32) {
    let mut wrote = Vec::new();
    loop {
        match next(shell) {
            android!(ShellOutput(output)) => wrote.extend(output.data),
            android!(ShellInputTaken(_)) => {}
            android!(ShellExited(exited)) => return (wrote, exited.exit_code),
            other => panic!("a shell said {other:?}"),
        }
    }
}

struct Rig {
    terminals: Arc<Terminals>,
    /// The host's ends of the connections the daemon opens.
    shells: Receiver<OwnedFd>,
    control: FromGuest,
    /// Each word to init, in order.
    switched: Arc<Mutex<Vec<bool>>>,
    /// The socket init makes for the daemon.
    socket: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn rig(host_listens: bool) -> Rig {
    let (to_host, control) = to_host::channel();
    let (opened, shells) = channel();
    let switched = Arc::new(Mutex::new(Vec::new()));
    // What init does: it starts the program, and ends and reaps it.
    let running: Mutex<Option<Child>> = Mutex::new(None);
    static RIGS: AtomicUsize = AtomicUsize::new(0);
    let number = RIGS.fetch_add(1, Ordering::Relaxed);
    let name = format!("dsa-shell-{}-{number}", std::process::id());
    let socket = std::env::temp_dir().join(name);
    let listener = UnixListener::bind(&socket).map_err(|why| why.to_string());
    let connects = socket.clone();
    let words = Arc::clone(&switched);
    let switch = move |on: bool| {
        words.lock().unwrap().push(on);
        let mut running = running.lock().unwrap();
        if on {
            let program = env!("CARGO_BIN_EXE_dsa-channeld");
            let started = Command::new(program)
                .arg("--shell-host")
                .arg(&connects)
                .spawn();
            *running = Some(started.map_err(|why| why.to_string())?);
        } else if let Some(mut child) = running.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        Ok(())
    };
    let opened = Mutex::new(opened);
    let connect = move || {
        if !host_listens {
            return Err("nobody listens".to_owned());
        }
        let (ours, theirs) = UnixStream::pair().map_err(|why| why.to_string())?;
        opened.lock().unwrap().send(theirs.into()).unwrap();
        Ok(ours.into())
    };
    // SAFETY: takes nothing and cannot fail.
    let user = unsafe { libc::getuid() };
    Rig {
        terminals: Terminals::new(to_host, Box::new(switch), Box::new(connect), listener, user),
        shells,
        control,
        switched,
        socket,
    }
}

impl Rig {
    fn open(&self, shell_id: u64, command: &[&str], pty: bool) -> Box<dyn Connection> {
        let asked = android!(ShellOpen(ShellOpen {
            shell_id,
            command: command.iter().map(|word| word.to_string()).collect(),
            rows: 24,
            cols: 80,
            pty,
        }));
        assert!(self.terminals.from_host(&asked));
        let mut shell = framed(self.shells.recv_timeout(WAIT).unwrap());
        // Its first word says which shell the connection is for.
        assert_eq!(next(&mut *shell), asked);
        shell
    }

    /// A shell with the host's service between it and a command line, as `dsa shell` has it.
    fn attach(&self, command: &[&str], pty: bool) -> (ShellStream, Passing) {
        let shell = ShellLink::new(1, self.open(1, command, pty));
        let (program, service) = UnixStream::pair().unwrap();
        let service = framed(service.into());
        let passing = std::thread::spawn(move || pass(service, shell));
        (ShellStream::new(framed(program.into())), passing)
    }
}

type Passing = JoinHandle<Result<(), TransportError>>;

/// More than anything between a command line and a program holds.
const MUCH: usize = 64 * SHELL_INPUT_WINDOW;

/// All a shell writes until `what` is in it.
fn until(shell: &mut ShellStream, what: &str) -> String {
    let mut wrote = String::new();
    while !wrote.contains(what) {
        match shell.reply().unwrap() {
            ShellReply::Output { data, .. } => wrote.push_str(&String::from_utf8_lossy(&data)),
            end => panic!("the shell ended with {end:?} after {wrote:?}"),
        }
    }
    wrote
}

/// The process whose number is the first line of `wrote`.
fn process(wrote: &str) -> OwnedFd {
    let number: libc::pid_t = wrote.lines().next().unwrap().trim().parse().unwrap();
    // SAFETY: takes no pointer and gives a new descriptor.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, number, 0) };
    assert!(fd >= 0, "{}", std::io::Error::last_os_error());
    // SAFETY: just made, and nobody else has it.
    unsafe { OwnedFd::from_raw_fd(fd as i32) }
}

/// Sleeps until the process has ended.
fn ends(process: &OwnedFd) {
    let mut wait = libc::pollfd {
        fd: process.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd.
    let ready = unsafe { libc::poll(&mut wait, 1, WAIT.as_millis() as i32) };
    assert_eq!(ready, 1, "the guest's command still runs");
}

#[test]
fn fr46_a_command_line_that_is_killed_ends_a_command_that_reads_nothing() {
    let rig = rig(true);
    for pty in [false, true] {
        let script = "echo $$; exec sleep 1000";
        let (mut shell, passing) = rig.attach(&["sh", "-c", script], pty);
        let process = process(&until(&mut shell, "\n"));
        shell.input().unwrap().write(&vec![b'\n'; MUCH]).unwrap();
        drop(shell);
        ends(&process);
        passing.join().unwrap().unwrap();
    }
}

#[test]
fn fr46_a_file_larger_than_every_window_comes_through_cat_byte_for_byte() {
    let rig = rig(true);
    let (mut shell, passing) = rig.attach(&["cat"], false);
    let file: Vec<u8> = (0..MUCH as u32 + 5)
        .map(|at| (at ^ (at >> 9)) as u8)
        .collect();
    let input = shell.input().unwrap();
    let sent = file.clone();
    let reads = std::thread::spawn(move || {
        let mut left = &sent[..];
        while !left.is_empty() {
            // As the command line reads its standard input: what there is room for.
            let part = input.room().unwrap().min(left.len());
            input.write(&left[..part]).unwrap();
            left = &left[part..];
        }
        input.end().unwrap();
    });
    let mut came = Vec::new();
    let end = loop {
        match shell.reply().unwrap() {
            ShellReply::Output { data, .. } => came.extend(data),
            end => break end,
        }
    };
    reads.join().unwrap();
    assert_eq!(
        end,
        ShellReply::Exited {
            code: 0,
            error: None
        }
    );
    assert!(came == file, "{} bytes of {}", came.len(), file.len());
    drop(shell);
    passing.join().unwrap().unwrap();
}

#[test]
fn fr46_a_size_reaches_a_command_that_reads_nothing_while_input_waits() {
    let rig = rig(true);
    let script = "stty raw -echo; trap 'stty size; exit 5' WINCH; echo ready; \
                  while :; do sleep 0.1; done";
    let (mut shell, passing) = rig.attach(&["sh", "-c", script], true);
    until(&mut shell, "ready");
    let input = shell.input().unwrap();
    input.write(&vec![b'a'; MUCH]).unwrap();
    input.resize(50, 132).unwrap();
    until(&mut shell, "50 132");
    assert_eq!(
        shell.reply().unwrap(),
        ShellReply::Exited {
            code: 5,
            error: None
        }
    );
    drop(shell);
    passing.join().unwrap().unwrap();
}

#[test]
fn fr46_a_command_line_that_reads_no_output_holds_up_neither_input_nor_its_leaving() {
    let rig = rig(true);
    let script = "echo $$; exec yes";
    let (mut shell, passing) = rig.attach(&["sh", "-c", script], false);
    let process = process(&until(&mut shell, "\n"));
    // Nothing reads what `yes` writes from here on.
    let input = shell.input().unwrap();
    input.write(&vec![b'a'; MUCH]).unwrap();
    input.resize(50, 132).unwrap();
    drop(shell);
    ends(&process);
    passing.join().unwrap().unwrap();
}

#[test]
fn fr46_each_shell_has_a_connection_of_its_own_and_none_holds_another_up() {
    let rig = rig(true);
    // One that never reads its input has as much of it waiting as the host may send.
    let mut deaf = rig.open(1, &["sleep", "1000"], false);
    let data = vec![b'a'; SHELL_INPUT_WINDOW];
    let input = frame(android!(ShellInput(ShellInput { shell_id: 1, data })));
    deaf.send(&input).unwrap();
    let mut taken = 0;
    while taken < SHELL_INPUT_WINDOW {
        match next(&mut *deaf) {
            android!(ShellInputTaken(part)) => taken += part.count as usize,
            other => panic!("a shell said {other:?}"),
        }
    }
    deaf.send(&input).unwrap();

    let mut failing = rig.open(2, &["false"], false);
    assert_eq!(to_its_end(&mut *failing), (Vec::new(), 1));
    drop(failing);

    let mut cat = rig.open(3, &["cat"], false);
    let data = b"\x00\xff\r\n".to_vec();
    cat.send(&frame(android!(ShellInput(ShellInput {
        shell_id: 3,
        data
    }))))
    .unwrap();
    cat.send(&frame(android!(ShellClose(ShellClose {
        shell_id: 3,
        hang_up: false,
    }))))
    .unwrap();
    assert_eq!(to_its_end(&mut *cat), (b"\x00\xff\r\n".to_vec(), 0));
    drop(cat);

    let script = "trap 'stty size; exit 5' WINCH; echo ready; while :; do sleep 0.1; done";
    let mut terminal = rig.open(4, &["sh", "-c", script], true);
    let mut wrote = Vec::new();
    while !String::from_utf8_lossy(&wrote).contains("ready") {
        match next(&mut *terminal) {
            android!(ShellOutput(output)) => wrote.extend(output.data),
            other => panic!("the shell said {other:?}"),
        }
    }
    terminal
        .send(&frame(android!(ShellResize(ShellResize {
            shell_id: 4,
            rows: 50,
            cols: 132,
        }))))
        .unwrap();
    let (wrote, code) = to_its_end(&mut *terminal);
    assert!(String::from_utf8_lossy(&wrote).contains("50 132"));
    assert_eq!(code, 5);
    drop(terminal);
    assert_eq!(*rig.switched.lock().unwrap(), [true], "one still runs");

    // The host's side of the deaf one leaves: it is hung up although it reads nothing, and init
    // stops the shell host after it. The next shell starts it again.
    deaf.close();
    let mut next_one = rig.open(5, &["sh", "-c", "exit 3"], false);
    assert_eq!(to_its_end(&mut *next_one), (Vec::new(), 3));
    drop(next_one);

    // A host that sends more than it may is hung up on.
    let mut rude = rig.open(6, &["sleep", "1000"], false);
    let data = vec![b'a'; 3 * SHELL_INPUT_WINDOW];
    rude.send(&frame(android!(ShellInput(ShellInput {
        shell_id: 6,
        data
    }))))
    .unwrap();
    assert_eq!(rude.recv(Some(WAIT)), Err(TransportError::Closed));
}

#[test]
fn fr46_a_shell_without_a_connection_is_refused_over_the_control_channel() {
    let rig = rig(false);
    let asked = android!(ShellOpen(ShellOpen {
        shell_id: 7,
        ..ShellOpen::default()
    }));
    assert!(rig.terminals.from_host(&asked));
    let frame = rig.control.recv_timeout(WAIT).unwrap();
    let said = dsa_protocol::decode(&frame).unwrap().body;
    let Some(android!(ShellExited(exited))) = said else {
        panic!("the daemon said {said:?}");
    };
    assert_eq!((exited.shell_id, exited.exit_code), (7, 127));
    assert!(exited.error.contains("nobody listens"));
    assert!(rig.switched.lock().unwrap().is_empty());
    // What is no request for a shell is somebody else's.
    let other = android!(ShellInput(ShellInput::default()));
    assert!(!rig.terminals.from_host(&other));
    assert_eq!(rig.shells.try_recv().ok().map(drop), None);
}
