//! A subsystem's command line at one end of a shell in the guest: the connection to the service
//! that carries the shell, and the loop between it and the terminal the command runs in.
//!
//! The command line reads the terminal it is in ([`here`]), asks its service for a shell
//! ([`open`] is the request), and once the service said that the shell is open, hands the
//! connection to [`run`]. What a shell runs as and how it is started are the subsystem's.

use std::io::{IsTerminal, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use dsx_protocol::host_api::types::{self, envelope::Body, request, Envelope};
use dsx_protocol::host_api::{decode, encode};
use dsx_protocol::SHELL_INPUT_WINDOW;
use dsx_transport::{Connection, FrameSender, TransportError};

use crate::console::{self, TerminalInput};
use crate::terminal::ShellSpec;

/// A shell that runs `command`, or an interactive one, as the terminal this program is in: it has
/// a terminal of its own when this program's input and output are one.
pub fn here(command: Vec<String>) -> ShellSpec {
    let pty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let (rows, cols) = pty.then(console::size).flatten().unwrap_or((0, 0));
    ShellSpec {
        command,
        rows,
        cols,
        pty,
    }
}

/// The request that opens the shell. After the service's answer that it is done, the connection
/// carries the shell alone.
pub fn open(spec: &ShellSpec) -> request::Body {
    let (rows, cols) = spec.size();
    request::Body::OpenShell(types::OpenShell {
        command: spec.command.clone(),
        rows: rows.into(),
        cols: cols.into(),
        pty: spec.pty,
        // The guest user's home. A command line that starts it elsewhere says so itself.
        folder: String::new(),
        folder_or_home: false,
    })
}

/// What a shell said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellReply {
    Output {
        data: Vec<u8>,
        stderr: bool,
    },
    /// It ended with this code; `error` says why one never started or was lost.
    Exited {
        code: i32,
        error: Option<String>,
    },
}

/// A connection that carries a shell in the guest. [`ShellStream::input`] gives a handle another
/// thread sends the terminal's input and size on, while this one waits for the shell's output.
pub struct ShellStream {
    connection: Box<dyn Connection>,
    /// `None` on a transport that cannot send while it receives.
    input: Option<ShellInput>,
}

/// Sends a terminal's input and size to its shell, from [`ShellStream::input`].
///
/// No more than [`SHELL_INPUT_WINDOW`] bytes are on their way that the shell has not taken. What
/// is written beyond them waits here, and goes out as [`ShellStream::reply`] hears that the shell
/// took some.
#[derive(Clone)]
pub struct ShellInput(Arc<Way>);

struct Way {
    now: Mutex<Input>,
    changed: Condvar,
}

struct Input {
    sender: Box<dyn FrameSender>,
    /// How many bytes may still be sent.
    room: usize,
    /// What was written and has no room yet, and whether the input ended behind it.
    waits: Vec<u8>,
    ended: bool,
    /// The shell takes nothing any more.
    gone: bool,
}

impl Input {
    fn send(&mut self, body: Body) -> Result<(), String> {
        if self.gone {
            return Err("the shell is gone".to_owned());
        }
        let frame = encode(&Envelope { body: Some(body) });
        self.sender.send(&frame).map_err(|why| {
            self.gone = true;
            why.to_string()
        })
    }

    /// Sends what waits, as far as there is room for it.
    fn give(&mut self) -> Result<(), String> {
        if self.gone {
            return Err("the shell is gone".to_owned());
        }
        let part = self.waits.len().min(self.room);
        if part > 0 {
            let rest = self.waits.split_off(part);
            let data = std::mem::replace(&mut self.waits, rest);
            self.room -= part;
            self.send(Body::ShellInput(types::ShellInput { data }))?;
        }
        if self.ended && self.waits.is_empty() {
            self.ended = false;
            self.send(Body::ShellInputEnd(types::ShellInputEnd {}))?;
        }
        Ok(())
    }
}

impl ShellInput {
    fn new(sender: Box<dyn FrameSender>) -> ShellInput {
        ShellInput(Arc::new(Way {
            now: Mutex::new(Input {
                sender,
                room: SHELL_INPUT_WINDOW,
                waits: Vec::new(),
                ended: false,
                gone: false,
            }),
            changed: Condvar::new(),
        }))
    }

    fn now(&self) -> MutexGuard<'_, Input> {
        self.0.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sleeps while the shell is there and `waits` says so.
    fn sleep_while(&self, mut waits: impl FnMut(&Input) -> bool) -> MutexGuard<'_, Input> {
        self.0
            .changed
            .wait_while(self.now(), |now| !now.gone && waits(now))
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The shell took `count` more bytes.
    fn taken(&self, count: usize) {
        let mut now = self.now();
        now.room = now.room.saturating_add(count).min(SHELL_INPUT_WINDOW);
        // A connection that fails here has its end read next.
        let _ = now.give();
        self.0.changed.notify_all();
    }

    fn gone(&self) {
        self.now().gone = true;
        self.0.changed.notify_all();
    }
}

impl TerminalInput for ShellInput {
    fn room(&self) -> Option<usize> {
        let now = self.sleep_while(|now| now.room == 0 || !now.waits.is_empty());
        (!now.gone).then_some(now.room)
    }

    fn keeps_more(&self) -> bool {
        !self
            .sleep_while(|now| now.waits.len() >= SHELL_INPUT_WINDOW)
            .gone
    }

    fn write(&self, data: &[u8]) -> Result<(), String> {
        let mut now = self.now();
        now.waits.extend_from_slice(data);
        now.give()
    }

    fn resize(&self, rows: u16, cols: u16) -> Result<(), String> {
        self.now().send(Body::ShellResize(types::ShellResize {
            rows: rows.into(),
            cols: cols.into(),
        }))
    }

    fn end(&self) -> Result<(), String> {
        let mut now = self.now();
        now.ended = true;
        now.give()
    }
}

impl ShellStream {
    /// The shell the service opened on `connection`.
    pub fn new(connection: Box<dyn Connection>) -> ShellStream {
        ShellStream {
            input: connection.try_clone_sender().map(ShellInput::new),
            connection,
        }
    }

    /// A handle that sends input from another thread. An error when the transport cannot send
    /// while it receives.
    pub fn input(&self) -> Result<ShellInput, String> {
        self.input
            .clone()
            .ok_or_else(|| "this connection cannot send while it receives".to_owned())
    }

    /// The shell's next output or its end, waiting as long as it takes. An error means the
    /// connection ended without the shell's end.
    pub fn reply(&mut self) -> Result<ShellReply, String> {
        let reply = self.next();
        if !matches!(reply, Ok(ShellReply::Output { .. })) {
            self.input_is_gone();
        }
        reply
    }

    fn next(&mut self) -> Result<ShellReply, String> {
        loop {
            let frame = match self.connection.recv(None) {
                Ok(frame) => frame,
                Err(TransportError::Timeout) => continue,
                Err(why) => return Err(format!("the shell's connection ended ({why})")),
            };
            return match decode(&frame).map_err(|why| why.to_string())?.body {
                Some(Body::ShellOutput(output)) => Ok(ShellReply::Output {
                    data: output.data,
                    stderr: output.stderr,
                }),
                Some(Body::ShellInputTaken(taken)) => {
                    if let Some(input) = &self.input {
                        input.taken(taken.count as usize);
                    }
                    continue;
                }
                Some(Body::ShellExited(exited)) => Ok(ShellReply::Exited {
                    code: exited.exit_code,
                    error: (!exited.error.is_empty()).then_some(exited.error),
                }),
                _ => Err("the service sent something else than the shell's output".to_owned()),
            };
        }
    }

    fn input_is_gone(&self) {
        if let Some(input) = &self.input {
            input.gone();
        }
    }
}

/// Whoever sleeps until the shell takes input is told that nobody hears of it any more.
impl Drop for ShellStream {
    fn drop(&mut self) {
        self.input_is_gone();
    }
}

/// Carries the shell on `connection` to and from this program's terminal, which is in raw input
/// meanwhile when the shell has a terminal too (`pty`), until the shell ends. Gives its exit code,
/// or why it never ran or was lost.
pub fn run(connection: Box<dyn Connection>, pty: bool) -> Result<i32, String> {
    let mut stream = ShellStream::new(connection);
    let input = stream.input()?;
    // The guard puts the terminal back, also when this returns early.
    let raw = pty.then(console::raw).transpose()?;
    console::carry_input(input, pty);
    let (code, error) = show(&mut stream, std::io::stdout(), std::io::stderr())?;
    drop(raw);
    match error {
        Some(why) => Err(why),
        None => Ok(code),
    }
}

/// Writes what the shell says to `out` and `err` until it ends.
fn show(
    stream: &mut ShellStream,
    mut out: impl Write,
    mut err: impl Write,
) -> Result<(i32, Option<String>), String> {
    loop {
        match stream.reply()? {
            ShellReply::Output { data, stderr } => {
                let to: &mut dyn Write = if stderr { &mut err } else { &mut out };
                // Whoever read this program's output is gone: so is the shell's, which hears it
                // as this connection ends.
                to.write_all(&data)
                    .and_then(|()| to.flush())
                    .map_err(|why| format!("the output cannot be written: {why}"))?;
            }
            ShellReply::Exited { code, error } => return Ok((code, error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(service: &mut dyn Connection, body: Body) {
        service
            .send(&encode(&Envelope { body: Some(body) }))
            .unwrap();
    }

    fn output(data: &[u8], stderr: bool) -> Body {
        Body::ShellOutput(types::ShellOutput {
            data: data.to_vec(),
            stderr,
        })
    }

    #[test]
    fn l_fr6_the_outputs_stay_apart_and_the_exit_code_comes_back() {
        let (ours, mut service) = dsx_transport::memory::connection_pair();
        say(&mut service, output(b"out", false));
        say(&mut service, output(b"err", true));
        say(&mut service, output(b" more", false));
        say(
            &mut service,
            Body::ShellExited(types::ShellExited {
                exit_code: 7,
                error: String::new(),
            }),
        );
        let mut stream = ShellStream::new(Box::new(ours));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(show(&mut stream, &mut out, &mut err), Ok((7, None)));
        assert_eq!(
            (out.as_slice(), err.as_slice()),
            (&b"out more"[..], &b"err"[..])
        );
        // A guest that is gone is no exit code.
        drop(service);
        assert!(show(&mut stream, &mut out, &mut err).is_err());
    }

    #[test]
    fn l_fr6_keys_and_sizes_reach_the_service_as_they_are() {
        let (ours, mut service) = dsx_transport::memory::connection_pair();
        let stream = ShellStream::new(Box::new(ours));
        let input = stream.input().unwrap();
        let _ = input.write(&[3, b'a']);
        let _ = input.resize(50, 100);
        let _ = input.end();
        let mut next = || decode(&service.recv(None).unwrap()).unwrap().body.unwrap();
        assert_eq!(
            next(),
            Body::ShellInput(types::ShellInput {
                data: vec![3, b'a']
            })
        );
        assert_eq!(
            next(),
            Body::ShellResize(types::ShellResize {
                rows: 50,
                cols: 100
            })
        );
        assert_eq!(next(), Body::ShellInputEnd(types::ShellInputEnd {}));
    }

    fn next(service: &mut dyn Connection) -> Body {
        decode(&service.recv(None).unwrap()).unwrap().body.unwrap()
    }

    fn taken(count: usize) -> Body {
        let count = count as u32;
        Body::ShellInputTaken(types::ShellInputTaken { count })
    }

    /// Reads the stream on a thread of its own, as [`run`] does, until the shell ended.
    fn reading(mut stream: ShellStream) -> std::thread::JoinHandle<Result<ShellReply, String>> {
        std::thread::spawn(move || stream.reply())
    }

    #[test]
    fn fr46_no_more_than_a_window_of_input_is_on_its_way() {
        let (ours, mut service) = dsx_transport::memory::connection_pair();
        let stream = ShellStream::new(Box::new(ours));
        let input = stream.input().unwrap();
        let data: Vec<u8> = (0..3 * SHELL_INPUT_WINDOW)
            .map(|at| (at / 7) as u8)
            .collect();
        assert_eq!(input.room(), Some(SHELL_INPUT_WINDOW));
        input.write(&data).unwrap();
        input.end().unwrap();
        // What waits holds no size back.
        input.resize(50, 100).unwrap();
        let mut got = Vec::new();
        let mut parts = Vec::new();
        let reads = reading(stream);
        loop {
            match next(&mut service) {
                Body::ShellInput(part) => {
                    // The answer to a part is what makes the next one come.
                    parts.push(part.data.len());
                    got.extend(part.data);
                }
                Body::ShellResize(size) => {
                    assert_eq!((size.rows, size.cols), (50, 100));
                    assert_eq!(parts, [SHELL_INPUT_WINDOW]);
                    say(&mut service, taken(SHELL_INPUT_WINDOW / 2));
                    say(&mut service, taken(SHELL_INPUT_WINDOW / 2));
                    say(&mut service, taken(SHELL_INPUT_WINDOW));
                }
                Body::ShellInputEnd(_) => break,
                other => panic!("the client said {other:?}"),
            }
        }
        // One message for each part of the window, whatever was written at once.
        let half = SHELL_INPUT_WINDOW / 2;
        assert_eq!(parts, [SHELL_INPUT_WINDOW, half, half, SHELL_INPUT_WINDOW]);
        assert_eq!(got, data);
        drop(service);
        assert!(reads.join().unwrap().is_err());
    }

    #[test]
    fn fr46_whoever_waits_for_room_hears_that_the_shell_is_gone() {
        for ends in [true, false] {
            let (ours, mut service) = dsx_transport::memory::connection_pair();
            let stream = ShellStream::new(Box::new(ours));
            let input = stream.input().unwrap();
            input.write(&vec![0; 2 * SHELL_INPUT_WINDOW]).unwrap();
            let waits = {
                let input = input.clone();
                std::thread::spawn(move || (input.room(), input.keeps_more()))
            };
            let reads = reading(stream);
            if ends {
                say(
                    &mut service,
                    Body::ShellExited(types::ShellExited::default()),
                );
            } else {
                drop(service);
            }
            assert_eq!(waits.join().unwrap(), (None, false));
            assert_eq!(reads.join().unwrap().is_ok(), ends);
            assert!(input.write(b"a").is_err());
            assert!(input.resize(1, 1).is_err());
        }
    }
}
