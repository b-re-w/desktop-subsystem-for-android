//! A subsystem's command line at one end of a shell in the guest: the connection to the service
//! that carries the shell, and the loop between it and the terminal the command runs in.
//!
//! The command line reads the terminal it is in ([`here`]), asks its service for a shell
//! ([`open`] is the request), and once the service said that the shell is open, hands the
//! connection to [`run`]. What a shell runs as and how it is started are the subsystem's.

use std::io::{IsTerminal, Write};

use dsx_protocol::host_api::types::{self, envelope::Body, request, Envelope};
use dsx_protocol::host_api::{decode, encode};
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
pub struct ShellStream(Box<dyn Connection>);

/// Sends a terminal's input and size to its shell, from [`ShellStream::input`].
pub struct ShellInput(Box<dyn FrameSender>);

impl ShellInput {
    fn send(&mut self, body: Body) -> Result<(), String> {
        let frame = encode(&Envelope { body: Some(body) });
        self.0.send(&frame).map_err(|why| why.to_string())
    }
}

impl TerminalInput for ShellInput {
    fn write(&mut self, data: &[u8]) -> Result<(), String> {
        let data = data.to_vec();
        self.send(Body::ShellInput(types::ShellInput { data }))
    }

    fn resize(&mut self, rows: u16, cols: u16) -> Result<(), String> {
        self.send(Body::ShellResize(types::ShellResize {
            rows: rows.into(),
            cols: cols.into(),
        }))
    }

    fn end(&mut self) -> Result<(), String> {
        self.send(Body::ShellInputEnd(types::ShellInputEnd {}))
    }
}

impl ShellStream {
    /// The shell the service opened on `connection`.
    pub fn new(connection: Box<dyn Connection>) -> ShellStream {
        ShellStream(connection)
    }

    /// A handle that sends input from another thread. An error when the transport cannot send
    /// while it receives.
    pub fn input(&self) -> Result<ShellInput, String> {
        self.0
            .try_clone_sender()
            .map(ShellInput)
            .ok_or_else(|| "this connection cannot send while it receives".to_owned())
    }

    /// The shell's next output or its end, waiting as long as it takes. An error means the
    /// connection ended without the shell's end.
    pub fn reply(&mut self) -> Result<ShellReply, String> {
        loop {
            let frame = match self.0.recv(None) {
                Ok(frame) => frame,
                Err(TransportError::Timeout) => continue,
                Err(why) => return Err(format!("the shell's connection ended ({why})")),
            };
            return match decode(&frame).map_err(|why| why.to_string())?.body {
                Some(Body::ShellOutput(output)) => Ok(ShellReply::Output {
                    data: output.data,
                    stderr: output.stderr,
                }),
                Some(Body::ShellExited(exited)) => Ok(ShellReply::Exited {
                    code: exited.exit_code,
                    error: (!exited.error.is_empty()).then_some(exited.error),
                }),
                _ => Err("the service sent something else than the shell's output".to_owned()),
            };
        }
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
        let mut input = ShellStream::new(Box::new(ours)).input().unwrap();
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
}
