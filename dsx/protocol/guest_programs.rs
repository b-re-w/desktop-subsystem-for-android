//! The channel over which the kernel's process learns from the service which program of the host's
//! the guest's processes of a name run from (`GuestProgramQuery` in `host_api.proto`).
//!
//! The process connects to the service, both say the local API's handshake, and then it asks one
//! thing at a time and the service answers each. Between questions the process's thread sleeps until
//! somebody wants to ask, and the service's in a read. The end of the connection is an answer to
//! everything that was asked: there is no program.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dsx_transport::{Connection, TransportError};

use crate::host_api::{client_connect, decode, encode, local_hello, service_accept, types};
use types::envelope::Body;
use types::Role;

/// How long either side waits for the other's handshake.
const WAIT: Duration = Duration::from_secs(10);

/// What the kernel's process has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// The first process of a name is about to start.
    Wants(String),
    /// The last process that ran from the program of this answer ended.
    Ended(u64),
}

#[derive(Default)]
struct State {
    said: VecDeque<Said>,
    over: bool,
}

/// What is to be told the service, from whoever has it to the thread that tells it. Whoever has it
/// waits for nobody.
#[derive(Clone, Default)]
pub struct Sayings(Arc<(Mutex<State>, Condvar)>);

impl Sayings {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0 .0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `false` once nobody tells the service any more.
    pub fn say(&self, said: Said) -> bool {
        let mut state = self.state();
        if state.over {
            return false;
        }
        state.said.push_back(said);
        self.0 .1.notify_all();
        true
    }

    /// Nothing more is told: [`ask`] ends.
    pub fn end(&self) {
        self.state().over = true;
        self.0 .1.notify_all();
    }

    fn next(&self) -> Option<Said> {
        let mut state = self.state();
        loop {
            if state.over {
                return None;
            }
            if let Some(said) = state.said.pop_front() {
                return Some(said);
            }
            state = (self.0 .1.wait(state)).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// The process's side: says the handshake on `connection`, then tells the service what `sayings`
/// has and gives `answered` each answer, until `sayings` or the connection ends. After that nothing
/// can be said any more ([`Sayings::say`]), and what was asked and not answered never is.
pub fn ask(
    mut connection: Box<dyn Connection>,
    build: &str,
    sayings: &Sayings,
    answered: &mut dyn FnMut(types::GuestProgram),
    log: &dyn Fn(&str),
) {
    let local = local_hello(Role::Client, build);
    let done = match client_connect(&mut *connection, &local, WAIT) {
        Ok(_) => ask_each(&mut *connection, sayings, answered),
        Err(why) => Err(why.to_string()),
    };
    if let Err(why) = done {
        log(&format!(
            "guest programs: the service says no more which program a process runs from: {why}"
        ));
    }
    sayings.end();
    connection.close();
}

fn ask_each(
    connection: &mut dyn Connection,
    sayings: &Sayings,
    answered: &mut dyn FnMut(types::GuestProgram),
) -> Result<(), String> {
    while let Some(said) = sayings.next() {
        let wants = matches!(said, Said::Wants(_));
        let body = match said {
            Said::Wants(name) => Body::GuestProgramQuery(types::GuestProgramQuery { name }),
            Said::Ended(number) => Body::GuestProgramEnded(types::GuestProgramEnded { number }),
        };
        let envelope = types::Envelope { body: Some(body) };
        (connection.send(&encode(&envelope))).map_err(|why| why.to_string())?;
        if wants {
            answered(answer(connection)?);
        }
    }
    Ok(())
}

fn answer(connection: &mut dyn Connection) -> Result<types::GuestProgram, String> {
    let frame = loop {
        match connection.recv(None) {
            Ok(frame) => break frame,
            Err(TransportError::Timeout) => continue,
            Err(why) => return Err(why.to_string()),
        }
    };
    match decode(&frame).map(|envelope| envelope.body) {
        Ok(Some(Body::GuestProgram(program))) => Ok(program),
        Ok(_) => Err("the answer was something other than a program".into()),
        Err(why) => Err(format!("the answer could not be read: {why}")),
    }
}

/// The service's side: says the handshake on a connection the process opened, then has `heard`
/// answer each question, until the connection ends. What `heard` returns for [`Said::Ended`] goes
/// nowhere. A frame it cannot read ends the connection: the process waits for an answer.
pub fn serve(
    mut connection: Box<dyn Connection>,
    build: &str,
    heard: &mut dyn FnMut(Said) -> types::GuestProgram,
    log: &dyn Fn(&str),
) {
    let local = local_hello(Role::Service, build);
    if let Err(why) = service_accept(&mut *connection, &local, WAIT) {
        log(&format!(
            "guest programs: the kernel's connection was refused: {why}"
        ));
        return;
    }
    loop {
        let frame = match connection.recv(None) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => continue,
            Err(_) => break,
        };
        match decode(&frame).map(|envelope| envelope.body) {
            Ok(Some(Body::GuestProgramQuery(asked))) => {
                let program = heard(Said::Wants(asked.name));
                let envelope = types::Envelope {
                    body: Some(Body::GuestProgram(program)),
                };
                if connection.send(&encode(&envelope)).is_err() {
                    break;
                }
            }
            Ok(Some(Body::GuestProgramEnded(ended))) => {
                heard(Said::Ended(ended.number));
            }
            Ok(_) => {
                log("guest programs: the kernel sent something other than a question");
                break;
            }
            Err(why) => {
                log(&format!(
                    "guest programs: the kernel sent an unreadable frame: {why}"
                ));
                break;
            }
        }
    }
    connection.close();
}
