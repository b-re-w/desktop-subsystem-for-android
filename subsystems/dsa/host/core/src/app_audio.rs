//! Each app's sound under its own name and volume on the host: the shared device layer's
//! [`dsx_hal::app_audio`], and the part that follows the user's Android through the local
//! API ([`follow`], [`AppAudioStream`]).

use std::time::Duration;

use dsa_transport::{Connection, Connector, Stop, TransportError};

use crate::background::valid_package;
use crate::follower::{both_ways, Reconnect, ServiceStarts};
use crate::host_api::UNTIL_CLOSED;
use crate::queue::Bell;

pub use dsx_hal::app_audio::*;

/// The name DSA's shared output plays under on the host.
pub const SHARED_LABEL: &str = crate::IDENTITY.product;

/// How long a request to the service is waited for.
const ANSWER: Duration = Duration::from_secs(5);

/// Follows the caller's Android's outputs into `volumes` until `stop` is set, and sends the
/// volumes the user sets on the host to the service. `guest_changed` hears each output whose
/// volume Android changed, for a host that has no mixer of its own per app. A lost
/// connection is made again as [`Reconnect`] says, so a service that is away wakes nothing
/// until `starts` says it listens; while there is none, every output plays as the shared one.
///
/// The lists are read with no time limit on this thread, and the volumes the user sets are
/// sent as they come on a thread of their own.
pub fn follow(
    connector: &mut dyn Connector,
    starts: &mut dyn ServiceStarts,
    build: &str,
    volumes: &AppVolumes,
    stop: &Stop,
    log: &(dyn Fn(&str) + Sync),
    guest_changed: &dyn Fn(&[AppStream]),
) {
    let changes = volumes.changes();
    let mut warned = false;
    let mut reach = Reconnect::new(starts);
    while reach.next(stop) {
        let watch = crate::host_api::HostApiClient::connect(connector, build, ANSWER)
            .and_then(|client| client.watch_app_audio())
            .and_then(|watch| watch.closer().map(|closer| (watch, closer)));
        let (mut watch, closer) = match watch {
            Ok(watch) => watch,
            Err(why) => {
                if !warned {
                    log(&format!(
                        "app audio: cannot follow Android's app volumes yet: {why}"
                    ));
                    warned = true;
                }
                // What the user sets meanwhile has nowhere to go.
                while changes.try_recv().is_ok() {}
                continue;
            }
        };
        if warned {
            log("app audio: following Android's app volumes");
        }
        warned = false;
        let first = volumes.update(watch.streams.clone());
        if !first.is_empty() {
            guest_changed(&first);
        }
        let bell = Bell::new();
        changes.ring(&bell);
        let changes = &changes;
        let sending = &mut *connector;
        let mut sender: Option<crate::host_api::HostApiClient> = None;
        both_ways(
            stop,
            closer,
            bell,
            move || {
                // Only the newest change of each app goes: a slider being dragged makes many.
                let mut latest: Vec<VolumeChange> = Vec::new();
                while let Ok(change) = changes.try_recv() {
                    latest.retain(|known| known.package_name != change.package_name);
                    latest.push(change);
                }
                for change in latest {
                    if sender.is_none() {
                        sender = crate::host_api::HostApiClient::connect(sending, build, ANSWER)
                            .map_err(|why| {
                                log(&format!(
                                    "app audio: the volume set on the host did not reach \
                                     Android: {why}"
                                ))
                            })
                            .ok();
                    }
                    if let Some(client) = sender.as_mut() {
                        if let Err(why) = client.set_app_volume(&change) {
                            log(&format!(
                                "app audio: the volume set on the host did not reach Android: \
                                 {why}"
                            ));
                            sender = None;
                        }
                    }
                }
                true
            },
            || match watch.next(UNTIL_CLOSED) {
                Ok(None) => true,
                Ok(Some(streams)) => {
                    let changed = volumes.update(streams);
                    if !changed.is_empty() {
                        guest_changed(&changed);
                    }
                    true
                }
                Err(why) => {
                    if !stop.is_stopped() {
                        log(&format!("app audio: the service connection ended: {why}"));
                    }
                    false
                }
            },
        );
        volumes.forget();
        reach.ended();
    }
}

/// The outputs of the caller's Android, from [`crate::host_api::HostApiClient::watch_app_audio`].
pub struct AppAudioStream {
    /// The outputs when the watch started.
    pub streams: Vec<AppStream>,
    pub(crate) connection: Box<dyn Connection>,
}

impl AppAudioStream {
    /// The next whole list, waiting at most `timeout`. `Ok(None)` means none came in time; an
    /// error means the connection has ended or the service sent something else.
    pub fn next(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<Vec<AppStream>>, crate::host_api::ClientError> {
        use crate::host_api::ClientError;
        use dsa_protocol::host_api::types::{envelope::Body, Envelope};
        let frame = match self.connection.recv(crate::host_api::wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(None),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        match dsa_protocol::host_api::decode(&frame) {
            Ok(Envelope {
                body: Some(Body::AppAudio(list)),
            }) => Ok(Some(streams_from_host_api(list, valid_package))),
            Ok(_) => Err(ClientError::Malformed(
                "expected the outputs of Android's sound".into(),
            )),
            Err(error) => Err(ClientError::Malformed(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn fr26_an_apps_session_identity_stays_what_it_was() {
        // The identity the host's mixer remembers an app's place by: SHA-256 over
        // "dsa app audio session\0" and the package name, as a name-based UUID.
        let mut hasher = Sha256::new();
        hasher.update(b"dsa app audio session\0");
        hasher.update(b"com.example.music");
        let digest = hasher.finalize();
        let mut id = [0u8; 16];
        id.copy_from_slice(&digest[..16]);
        id[6] = (id[6] & 0x0f) | 0x50;
        id[8] = (id[8] & 0x3f) | 0x80;
        assert_eq!(
            session_id(crate::IDENTITY.desktop_id, "com.example.music"),
            id
        );
    }
}
