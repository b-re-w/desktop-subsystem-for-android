//! The shells of the host's terminal, from the daemon's side to the shell host's own process.
#![cfg(target_os = "linux")]

use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsa_guest_channeld::shell_host::Terminals;
use dsa_guest_channeld::to_host::{self, FromGuest};
use dsa_guest_transport::host::framed;
use dsa_protocol::control::envelope::Body;
use dsa_protocol::control::{Envelope, ShellClose, ShellInput, ShellOpen, ShellResize};
use dsa_transport::Connection;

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
            Body::ShellOutput(output) => wrote.extend(output.data),
            Body::ShellExited(exited) => return (wrote, exited.exit_code),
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
        let asked = Body::ShellOpen(ShellOpen {
            shell_id,
            command: command.iter().map(|word| word.to_string()).collect(),
            rows: 24,
            cols: 80,
            pty,
        });
        assert!(self.terminals.from_host(&asked));
        let mut shell = framed(self.shells.recv_timeout(WAIT).unwrap());
        // Its first word says which shell the connection is for.
        assert_eq!(next(&mut *shell), asked);
        shell
    }
}

// One test: the shell host finds the daemon by a name of the whole computer.
#[test]
fn fr46_each_shell_has_a_connection_of_its_own_and_none_holds_another_up() {
    let rig = rig(true);
    // One that never reads its input is given more than anything on the way holds.
    let mut deaf = rig.open(1, &["sleep", "1000"], false);
    let mut to_deaf = deaf.try_clone_sender().unwrap();
    let stuck = std::thread::spawn(move || {
        let data = vec![b'a'; 64 << 10];
        let input = frame(Body::ShellInput(ShellInput { shell_id: 1, data }));
        while to_deaf.send(&input).is_ok() {}
    });

    let mut failing = rig.open(2, &["false"], false);
    assert_eq!(to_its_end(&mut *failing), (Vec::new(), 1));
    drop(failing);

    let mut cat = rig.open(3, &["cat"], false);
    let data = b"\x00\xff\r\n".to_vec();
    cat.send(&frame(Body::ShellInput(ShellInput { shell_id: 3, data })))
        .unwrap();
    cat.send(&frame(Body::ShellClose(ShellClose {
        shell_id: 3,
        hang_up: false,
    })))
    .unwrap();
    assert_eq!(to_its_end(&mut *cat), (b"\x00\xff\r\n".to_vec(), 0));
    drop(cat);

    let script = "trap 'stty size; exit 5' WINCH; echo ready; while :; do sleep 0.1; done";
    let mut terminal = rig.open(4, &["sh", "-c", script], true);
    let mut wrote = Vec::new();
    while !String::from_utf8_lossy(&wrote).contains("ready") {
        match next(&mut *terminal) {
            Body::ShellOutput(output) => wrote.extend(output.data),
            other => panic!("the shell said {other:?}"),
        }
    }
    terminal
        .send(&frame(Body::ShellResize(ShellResize {
            shell_id: 4,
            rows: 50,
            cols: 132,
        })))
        .unwrap();
    let (wrote, code) = to_its_end(&mut *terminal);
    assert!(String::from_utf8_lossy(&wrote).contains("50 132"));
    assert_eq!(code, 5);
    drop(terminal);
    assert_eq!(*rig.switched.lock().unwrap(), [true], "one still runs");

    // The host's side of the deaf one leaves: it is hung up although it reads nothing, and init
    // stops the shell host after it. The next shell starts it again.
    deaf.close();
    stuck.join().unwrap();
    let mut next_one = rig.open(5, &["sh", "-c", "exit 3"], false);
    assert_eq!(to_its_end(&mut *next_one), (Vec::new(), 3));
    drop(next_one);
}

#[test]
fn fr46_a_shell_without_a_connection_is_refused_over_the_control_channel() {
    let rig = rig(false);
    let asked = Body::ShellOpen(ShellOpen {
        shell_id: 7,
        ..ShellOpen::default()
    });
    assert!(rig.terminals.from_host(&asked));
    let frame = rig.control.recv_timeout(WAIT).unwrap();
    let said = dsa_protocol::decode(&frame).unwrap().body;
    let Some(Body::ShellExited(exited)) = said else {
        panic!("the daemon said {said:?}");
    };
    assert_eq!((exited.shell_id, exited.exit_code), (7, 127));
    assert!(exited.error.contains("nobody listens"));
    assert!(rig.switched.lock().unwrap().is_empty());
    // What is no request for a shell is somebody else's.
    let other = Body::ShellInput(ShellInput::default());
    assert!(!rig.terminals.from_host(&other));
    assert_eq!(rig.shells.try_recv().ok().map(drop), None);
}
