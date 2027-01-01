//! The part of the service end of the local API that is the same whatever a service answers: taking
//! its clients, and the conversation with each up to the request and after the answer.
//!
//! [`serve_clients`] gives each client a thread of its own and ends with the service, and
//! [`answer_requests`] says the handshake with one and hands on each request it makes. What a request
//! means is the caller's: [`crate::dispatch`] for a guest with windows, tasks and settings, and a
//! subsystem of another kind by itself. A stream after a request is carried by
//! [`crate::service::carry_stream`].

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Duration;

use dsx_protocol::host_api::types::{self, envelope::Body, Envelope, Request, Response};
use dsx_protocol::host_api::{decode_owned, send, service_accept};
use dsx_transport::accept_wait::{serve_each, Hold};
use dsx_transport::{Connection, Listener, Stop, TransportError};

/// Serves each client that `accept` takes from `listener`, with what `accept` knows of it, on a thread
/// of its own called `name`, until `stop` is set or the listener is closed. The stop ends the
/// connections too, so a stream that one carries ends at once rather than with its client. A client
/// whose request ends in a panic loses its own connection alone.
///
/// A listener that cannot take the next client at all is asked again once a connection that is served
/// here ended and gave back what it held ([`dsx_transport::accept_wait`]). With none open nothing will,
/// and the failure is returned.
pub fn serve_clients<L: Listener + ?Sized, A: Send + 'static>(
    listener: &mut L,
    accept: impl FnMut(&mut L) -> Result<(Box<dyn Connection>, A), TransportError>,
    stop: &Stop,
    name: &str,
    serve: impl Fn(Box<dyn Connection>, A) + Send + Sync + 'static,
) -> Result<(), TransportError> {
    let ends = stop.clone();
    let serve = move |_hold: Hold, (connection, about): (Box<dyn Connection>, A)| {
        let closer = connection.closer().ok();
        let _closing = closer.map(|closer| ends.close_on_stop(closer));
        let _ = catch_unwind(AssertUnwindSafe(|| serve(connection, about)));
    };
    let failed = |why: &TransportError| match why {
        TransportError::Closed => {
            eprintln!("local API: the listener has ended, so no connection is taken any more");
        }
        why => eprintln!("local API: a client could not be served: {why}"),
    };
    let ended = serve_each(listener, accept, stop, name, failed, serve);
    if ended.is_err() {
        eprintln!(
            "local API: no connection is open whose end could give back what the listener lacks, \
             so the service stops with the failure"
        );
    }
    ended
}

/// Serves one client, `who` in the log, until it leaves or breaks the protocol, which closes its
/// connection. `hello` is what this service says of itself, and the client has `wait` to say its own.
///
/// Each request goes to `answer` with the client's build. It gives the connection back with the answer
/// to send, or with none when it sent that itself before something that follows it. Or it keeps the
/// connection for a stream of its own, with which this returns.
pub fn answer_requests(
    mut connection: Box<dyn Connection>,
    hello: &types::Hello,
    wait: Duration,
    who: &str,
    mut answer: impl FnMut(
        Box<dyn Connection>,
        &str,
        Request,
    ) -> Option<(Box<dyn Connection>, Option<Response>)>,
) {
    let client = match service_accept(&mut *connection, hello, wait) {
        Ok(hello) => hello.build,
        Err(why) => return eprintln!("local API: refused {who}: {why}"),
    };
    while let Ok(frame) = connection.recv(None) {
        let request = match decode_owned(frame) {
            Ok(Envelope {
                body: Some(Body::Request(request)),
            }) => request,
            Ok(_) => {
                eprintln!(
                    "local API: {who} sent something other than a request; closing its connection"
                );
                return connection.close();
            }
            Err(why) => {
                eprintln!(
                    "local API: {who} sent an unreadable frame ({why}); closing its connection"
                );
                return connection.close();
            }
        };
        let Some((back, response)) = answer(connection, &client, request) else {
            return;
        };
        connection = back;
        if let Some(response) = response {
            if send(&mut *connection, Body::Response(response)).is_err() {
                return;
            }
        }
    }
}
