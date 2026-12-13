//! The watcher that answers the guest's address lookups: [`serve`], over the local API, and
//! the device lenders' [`serve_follower`].
//!
//! The lookups, their checks and the [`BoundaryGeocoder`] are in the shared device layer,
//! re-exported here with the rest of it.

use std::time::{Duration, Instant};

use dsa_transport::{Connector, Stop};

pub use dsx_hal::geocode::*;

use crate::follower::{Reconnect, ServiceStarts};
use crate::host_api::{HostApiClient, UNTIL_CLOSED};

/// How long a request to the service is waited for.
const ANSWER: Duration = Duration::from_secs(5);

/// What the device lenders of the Linux and macOS hosts call their address follower to the
/// service.
const DEVICES_BUILD: &str = "dsa-devices geocode";

/// The address follower of a device lender: [`serve_boundaries`] under the name the lenders
/// give it, for the thread the lender starts it on.
pub fn serve_follower(
    mut connector: Box<dyn Connector>,
    mut starts: Box<dyn ServiceStarts>,
    stop: Stop,
    log: crate::follower::Log,
) {
    serve_boundaries(
        &mut *connector,
        &mut *starts,
        DEVICES_BUILD,
        &stop,
        &|line| log(line),
    );
}

/// Answers the lookups of the caller's Android from the administrative boundaries installed
/// beside this program ([`BoundaryGeocoder::for_this_program`]) until `stop` is set, saying
/// where they are read from first. Nothing is sent over the network, so the position stays on
/// the computer.
pub fn serve_boundaries(
    connector: &mut dyn Connector,
    starts: &mut dyn ServiceStarts,
    build: &str,
    stop: &Stop,
    log: &dyn Fn(&str),
) {
    let mut geocoder = BoundaryGeocoder::for_this_program();
    log(&format!(
        "geocoding: answering from {}",
        geocoder.path().display()
    ));
    serve(connector, starts, build, &mut geocoder, stop, log);
}

/// Answers the lookups of the caller's Android with `geocoder` until `stop` is set, one at a
/// time, connecting to the service again whenever the connection ends, as [`Reconnect`] says:
/// a service that is away wakes nothing until `starts` says it listens. The watch waits for
/// the next lookup with no time limit, or until the geocoder wants to let go of what it holds
/// ([`Geocoder::idle_at`]); the stop ends it at once.
pub fn serve(
    connector: &mut dyn Connector,
    starts: &mut dyn ServiceStarts,
    build: &str,
    geocoder: &mut dyn Geocoder,
    stop: &Stop,
    log: &dyn Fn(&str),
) {
    let mut warned = false;
    let mut reach = Reconnect::new(starts);
    while reach.next(stop) {
        let stream = HostApiClient::connect(connector, build, ANSWER)
            .and_then(|client| client.watch_geocoding())
            .and_then(|stream| stream.closer().map(|closer| (stream, closer)));
        let (mut stream, closer) = match stream {
            Ok(stream) => stream,
            Err(why) => {
                if !warned {
                    log(&format!(
                        "geocoding: cannot answer Android's lookups yet: {why}"
                    ));
                    warned = true;
                }
                continue;
            }
        };
        warned = false;
        let _closing = stop.close_on_stop(closer);
        loop {
            let limit = geocoder.idle_at().map_or(UNTIL_CLOSED, |at| {
                at.saturating_duration_since(Instant::now())
            });
            let query = match stream.next(limit) {
                Ok(None) => {
                    geocoder.idle();
                    continue;
                }
                Ok(Some(query)) => query,
                Err(why) => {
                    if !stop.is_stopped() {
                        log(&format!("geocoding: the service connection ended: {why}"));
                    }
                    break;
                }
            };
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| geocoder.geocode(&query)))
                    .unwrap_or_else(|_| {
                        Err(GeocodeError::new(
                            GeocodeErrorKind::Unavailable,
                            "the geocoding code failed",
                        ))
                    });
            if let Err(error) = &outcome {
                log(&format!("geocoding: a lookup failed: {}", error.message));
            }
            let reported = HostApiClient::connect(connector, build, ANSWER)
                .and_then(|mut client| client.report_geocode(query.query_id, &outcome));
            if let Err(why) = reported {
                log(&format!(
                    "geocoding: the answer did not reach Android: {why}"
                ));
            }
        }
        reach.ended();
    }
}
