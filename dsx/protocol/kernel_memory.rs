//! The exchange over which the guest's kernel's process tells the host's service what the
//! guest's memory is (`KernelMemoryQuery`, `KernelMemory` in `host_api.proto`), each page once
//! however many processes show it.
//!
//! The process connects to the service, both say the local API's handshake, and the process
//! then waits: it says nothing until it is asked. The service asks only when a memory report is
//! asked for, and the process answers what is so at that moment. Nothing waits on a timer
//! meanwhile: the process sleeps in a read until a question comes or the connection ends.
//!
//! Over the same connection the service says which of the guest's ports are open at the host's
//! localhost ([`tell_localhost_ports`]), so that needs no thread and no connection of its own.

use std::time::Duration;

use dsx_transport::{Connection, FrameSender, TransportError};

use crate::host_api::{client_connect, decode, encode, local_hello, service_accept, types};
use types::envelope::Body;
use types::Role;

/// How long either side waits for the other's handshake, and the service for an answer: a
/// process that is there answers at once.
pub const WAIT: Duration = Duration::from_secs(10);

/// The process's side: says the handshake on `connection`, then answers each question with what
/// `memory` says and gives `ports` each rule for the guest's ports, until the connection ends.
/// Frames it cannot read are logged and dropped.
pub fn answer(
    mut connection: Box<dyn Connection>,
    build: &str,
    memory: &dyn Fn() -> types::KernelMemory,
    ports: &dyn Fn(types::LocalhostPorts),
    log: &dyn Fn(&str),
) {
    let local = local_hello(Role::Client, build);
    if let Err(why) = client_connect(&mut *connection, &local, WAIT) {
        log(&format!(
            "kernel memory: the service did not take this process's answers: {why}"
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
            Ok(Some(Body::KernelMemoryQuery(_))) => {
                let envelope = types::Envelope {
                    body: Some(Body::KernelMemory(memory())),
                };
                if connection.send(&encode(&envelope)).is_err() {
                    break;
                }
            }
            Ok(Some(Body::LocalhostPorts(rule))) => ports(rule),
            Ok(_) => log("kernel memory: the service sent something other than a question"),
            Err(why) => log(&format!(
                "kernel memory: the service sent an unreadable frame: {why}"
            )),
        }
    }
    connection.close();
}

/// The service's side of the handshake on a connection the process opened.
pub fn accept(connection: &mut dyn Connection, build: &str) -> Result<(), String> {
    let local = local_hello(Role::Service, build);
    service_accept(connection, &local, WAIT)
        .map(drop)
        .map_err(|why| why.to_string())
}

/// Tells the process at the other end of `connection` which of the guest's ports are open at the
/// host's localhost, from now on. It answers nothing: what became of each port comes with where
/// the guest's programs listen ([`crate::listening_ports`]).
pub fn tell_localhost_ports(
    connection: &mut dyn FrameSender,
    rule: types::LocalhostPorts,
) -> Result<(), TransportError> {
    connection.send(&encode(&types::Envelope {
        body: Some(Body::LocalhostPorts(rule)),
    }))
}

/// Asks the process at the other end of `connection` what the guest's memory is now, and waits
/// at most [`WAIT`] for the answer.
pub fn ask(connection: &mut dyn Connection) -> Result<types::KernelMemory, String> {
    let question = types::Envelope {
        body: Some(Body::KernelMemoryQuery(types::KernelMemoryQuery {})),
    };
    connection
        .send(&encode(&question))
        .map_err(|why| format!("the question could not be sent: {why}"))?;
    let frame = connection
        .recv(Some(WAIT))
        .map_err(|why| format!("no answer came: {why}"))?;
    match decode(&frame).map(|envelope| envelope.body) {
        Ok(Some(Body::KernelMemory(memory))) => Ok(memory),
        Ok(_) => Err("the answer was something other than the kernel's memory".into()),
        Err(why) => Err(format!("the answer could not be read: {why}")),
    }
}
