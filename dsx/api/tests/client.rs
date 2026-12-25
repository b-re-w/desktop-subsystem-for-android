//! The client end of the local API over a connection that says how long each read waits.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsx_api::client::{Client, UNTIL_CLOSED};
use dsx_protocol::host_api::types::{
    envelope::Body, request, response, Done, Envelope, GetStatus, Request, Response, Role,
};
use dsx_protocol::host_api::{decode, local_hello, send, service_accept};
use dsx_transport::{memory, Closer, Connection, Connector, TransportError};

const WAIT: Duration = Duration::from_secs(10);

/// A connection that keeps the time limit of each read.
struct Timed {
    connection: Box<dyn Connection>,
    limits: Arc<Mutex<Vec<Option<Duration>>>>,
}

impl Connection for Timed {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.connection.send(frame)
    }

    fn recv(&mut self, timeout: Option<Duration>) -> Result<Vec<u8>, TransportError> {
        self.limits.lock().unwrap().push(timeout);
        self.connection.recv(timeout)
    }

    fn close(&mut self) {
        self.connection.close();
    }

    fn closer(&self) -> Result<Closer, TransportError> {
        self.connection.closer()
    }
}

/// Gives the one connection it has.
struct One(Option<Timed>);

impl Connector for One {
    fn connect(&mut self, _: Duration) -> Result<Box<dyn Connection>, TransportError> {
        let one = self.0.take().ok_or(TransportError::Closed)?;
        Ok(Box::new(one))
    }
}

/// A read that is given the longest time there is adds it to the time now, which no clock holds.
#[test]
fn x_fr30_an_answer_is_waited_for_with_no_limit_when_the_client_asks_so() {
    let (ours, mut theirs) = memory::connection_pair();
    let service = std::thread::spawn(move || {
        service_accept(&mut theirs, &local_hello(Role::Service, "service"), WAIT).unwrap();
        for _ in 0..2 {
            let Ok(Envelope {
                body: Some(Body::Request(Request { id, .. })),
            }) = decode(&theirs.recv(Some(WAIT)).unwrap())
            else {
                panic!("something else than a request came");
            };
            let body = Some(response::Body::Done(Done {}));
            send(&mut theirs, Body::Response(Response { id, body })).unwrap();
        }
    });
    let limits = Arc::new(Mutex::new(Vec::new()));
    let timed = Timed {
        connection: Box::new(ours),
        limits: Arc::clone(&limits),
    };
    let mut client = Client::<()>::connect(&mut One(Some(timed)), "client", WAIT).unwrap();
    limits.lock().unwrap().clear();
    let ask = request::Body::GetStatus(GetStatus {});
    client.exchange(ask.clone(), UNTIL_CLOSED).unwrap();
    client.exchange(ask, WAIT).unwrap();
    assert_eq!(*limits.lock().unwrap(), [None, Some(WAIT)]);
    service.join().unwrap();
}
