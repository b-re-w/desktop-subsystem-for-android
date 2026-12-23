//! The channel over which the kernel's process tells the service where the guest's programs listen
//! for connections (`ListeningPorts` in `host_api.proto`).
//!
//! The process connects to the service, both say the local API's handshake, and the process says
//! where they listen now and again each time it changed. Nothing is asked for: the process sleeps
//! until there is news, and the service in a read.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dsx_transport::{Connection, TransportError};

use crate::host_api::{client_connect, decode, encode, local_hello, service_accept, types};
use types::envelope::Body;
use types::Role;

/// How long either side waits for the other's handshake.
const WAIT: Duration = Duration::from_secs(10);

/// What was heard last and not told yet, and whether it goes on.
#[derive(Default)]
struct State {
    news: Option<Vec<types::ListeningPort>>,
    over: bool,
}

/// Where the guest's programs listen, from whoever hears it to the thread that tells it. Only the
/// latest is kept: whoever hears it waits for nobody.
#[derive(Clone, Default)]
pub struct Latest(Arc<(Mutex<State>, Condvar)>);

impl Latest {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0 .0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, ports: Vec<types::ListeningPort>) {
        self.state().news = Some(ports);
        self.0 .1.notify_all();
    }

    /// Nothing more comes: [`tell`] ends once it told what there is.
    pub fn end(&self) {
        self.state().over = true;
        self.0 .1.notify_all();
    }

    fn next(&self) -> Option<Vec<types::ListeningPort>> {
        let mut state = self.state();
        loop {
            if let Some(ports) = state.news.take() {
                return Some(ports);
            }
            if state.over {
                return None;
            }
            state = (self.0 .1.wait(state)).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// The process's side: says the handshake on `connection`, then each time what `latest` has, until
/// it ends or the connection does.
pub fn tell(mut connection: Box<dyn Connection>, build: &str, latest: &Latest, log: &dyn Fn(&str)) {
    let local = local_hello(Role::Client, build);
    if let Err(why) = client_connect(&mut *connection, &local, WAIT) {
        log(&format!(
            "listening ports: the service does not take them: {why}"
        ));
        return;
    }
    while let Some(ports) = latest.next() {
        let envelope = types::Envelope {
            body: Some(Body::ListeningPorts(types::ListeningPorts { ports })),
        };
        if let Err(why) = connection.send(&encode(&envelope)) {
            log(&format!(
                "listening ports: the service hears of them no more: {why}"
            ));
            break;
        }
    }
    connection.close();
}

/// The service's side: says the handshake on a connection the process opened, then gives `heard`
/// each list that comes, until the connection ends. Frames it cannot read are logged and dropped.
pub fn hear(
    mut connection: Box<dyn Connection>,
    build: &str,
    heard: &mut dyn FnMut(Vec<types::ListeningPort>),
    log: &dyn Fn(&str),
) {
    let local = local_hello(Role::Service, build);
    if let Err(why) = service_accept(&mut *connection, &local, WAIT) {
        log(&format!(
            "listening ports: the kernel's connection was refused: {why}"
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
            Ok(Some(Body::ListeningPorts(list))) => heard(list.ports),
            Ok(_) => log("listening ports: the kernel sent something other than them"),
            Err(why) => log(&format!(
                "listening ports: the kernel sent an unreadable frame: {why}"
            )),
        }
    }
}
