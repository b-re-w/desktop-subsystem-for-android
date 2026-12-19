//! A follower's watch of the status of the caller's guest, through the local API.
//!
//! The rest of what followers share is in the shared core's process layer
//! (`dsx_process::follower`).

use dsx_process::follower::{Reconnect, ServiceStarts};
use dsx_transport::Stop;

use crate::client::{IntoClient, UNTIL_CLOSED};
use crate::status::StatusNews;

/// Follows the caller's guest through a watch of its status
/// ([`crate::client::Client::watch_status`]) until `stop` comes.
///
/// `connect` opens a connection to the service. `news` gets everything the watch says: the
/// state as it is when each watch begins, then each change, and each save of settings.
/// `lost` gets why the service could not be reached, or why a watch ended; until the next
/// watch begins nothing is known of the state. Between watches the follower waits as
/// [`Reconnect`] says: a watch that ended is tried again at once, and one that could not be
/// made only once `starts` says the service has begun listening. Otherwise it waits on the
/// watch with no time limit: nothing wakes it but what the service says, and the stop ends
/// that wait too. No wait in it has a time limit.
pub fn follow_status<C: IntoClient>(
    stop: &Stop,
    starts: &mut dyn ServiceStarts,
    mut connect: impl FnMut() -> Result<C, String>,
    mut news: impl FnMut(StatusNews<C::Subsystem>),
    mut lost: impl FnMut(&str),
) {
    let mut reach = Reconnect::new(starts);
    while reach.next(stop) {
        let watched = connect().and_then(|client| {
            client
                .into_client()
                .watch_status()
                .map_err(|error| format!("the status cannot be watched: {error}"))
        });
        let mut stream = match watched {
            Ok(stream) => stream,
            Err(why) => {
                lost(&why);
                continue;
            }
        };
        // Every transport gives a closer; one that did not would hold the stop until the
        // service closed the watch.
        let _closing = match stream.closer() {
            Ok(closer) => Some(stop.close_on_stop(closer)),
            Err(error) => {
                lost(&format!(
                    "the watch of the status cannot be ended on a stop: {error}"
                ));
                None
            }
        };
        loop {
            match stream.next(UNTIL_CLOSED) {
                Ok(Some(said)) => news(said),
                Ok(None) => {}
                Err(error) => {
                    if !stop.is_stopped() {
                        lost(&format!("the watch of the status ended: {error}"));
                    }
                    break;
                }
            }
        }
        reach.ended();
    }
}
