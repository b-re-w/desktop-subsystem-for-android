//! Taking the clients of the local API and answering their requests, whatever the service.

use std::sync::mpsc::channel;
use std::time::Duration;

use dsx_api::service::error;
use dsx_api::serving::{answer_requests, serve_clients};
use dsx_protocol::host_api::types::{
    self, envelope::Body, request, response, Envelope, ErrorCode, Request, Response, Role,
};
use dsx_protocol::host_api::{client_connect, decode, local_hello, send};
use dsx_transport::memory::{pair, MemoryListener};
use dsx_transport::{Connection, Connector, Listener, Stop, TransportError};

const WAIT: Duration = Duration::from_secs(10);

/// A service that knows two requests: one it answers, and one it keeps the connection for.
fn serve(connection: Box<dyn Connection>) {
    let hello = local_hello(Role::Service, "service");
    let answer = |mut connection: Box<dyn Connection>, client: &str, asked: Request| {
        assert_eq!(client, "client");
        let body = match asked.body {
            Some(request::Body::GetStatus(_)) => response::Body::Done(types::Done {}),
            Some(request::Body::WatchStatus(_)) => {
                let body = Some(response::Body::Done(types::Done {}));
                let answer = Response { id: asked.id, body };
                send(&mut *connection, Body::Response(answer)).unwrap();
                // Until the client leaves or the service ends.
                while connection.recv(None).is_ok() {}
                return None;
            }
            Some(request::Body::StopSession(_)) => panic!("this one cannot be answered"),
            _ => error(ErrorCode::UnknownRequest, "not known".into()),
        };
        let id = asked.id;
        Some((
            connection,
            Some(Response {
                id,
                body: Some(body),
            }),
        ))
    };
    answer_requests(connection, &hello, WAIT, "a client", answer);
}

fn ask(connection: &mut dyn Connection, id: u64, body: request::Body) -> Option<response::Body> {
    let request = Request {
        id,
        body: Some(body),
    };
    send(connection, Body::Request(request)).ok()?;
    match decode(&connection.recv(Some(WAIT)).ok()?).unwrap() {
        Envelope {
            body: Some(Body::Response(response)),
        } => {
            assert_eq!(response.id, id);
            response.body
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn x_fr30_each_client_is_answered_and_the_stop_ends_what_it_was_given() {
    let (mut listener, mut connector) = pair();
    let stop = Stop::new();
    let (ends, over) = (stop.clone(), channel());
    let serving = std::thread::spawn(move || {
        let accept = |one: &mut MemoryListener| Ok((one.accept(None)?, "of the test"));
        let ended = serve_clients(&mut listener, accept, &ends, "test", |connection, who| {
            assert_eq!(who, "of the test");
            serve(connection);
        });
        over.0.send(ended).unwrap();
    });
    let mut client = || {
        let mut connection = connector.connect(WAIT).unwrap();
        let hello = local_hello(Role::Client, "client");
        client_connect(&mut *connection, &hello, WAIT).unwrap();
        connection
    };
    let done = || Some(response::Body::Done(types::Done {}));
    let status = || request::Body::GetStatus(Default::default());

    let mut watches = client();
    let watch = request::Body::WatchStatus(Default::default());
    assert_eq!(ask(&mut *watches, 1, watch), done());

    // One that keeps its connection holds up no other, and neither does one that panics.
    let mut panics = client();
    let stops = request::Body::StopSession(Default::default());
    assert_eq!(ask(&mut *panics, 1, stops), None);
    let mut asks = client();
    assert_eq!(ask(&mut *asks, 1, status()), done());
    let other = request::Body::FreezeSession(Default::default());
    let Some(response::Body::Error(why)) = ask(&mut *asks, 2, other) else {
        panic!("it knows no such request");
    };
    assert_eq!(why.code, ErrorCode::UnknownRequest as i32);
    assert_eq!(ask(&mut *asks, 3, status()), done());

    // What is no request ends the connection it came on alone.
    let mut wrong = client();
    let answer = Response {
        id: 1,
        body: done(),
    };
    send(&mut *wrong, Body::Response(answer)).unwrap();
    assert_eq!(wrong.recv(Some(WAIT)), Err(TransportError::Closed));
    let mut broken = client();
    broken.send(&[0xff; 3]).unwrap();
    assert_eq!(broken.recv(Some(WAIT)), Err(TransportError::Closed));
    assert_eq!(ask(&mut *asks, 4, status()), done());

    stop.stop();
    assert_eq!(over.1.recv_timeout(WAIT), Ok(Ok(())));
    for mut connection in [watches, asks] {
        assert_eq!(connection.recv(Some(WAIT)), Err(TransportError::Closed));
    }
    serving.join().unwrap();
}
