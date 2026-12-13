//! The watcher that gives the host's location to the guest: [`follow`], over the local API.
//!
//! The rules it follows, apart from any transport, are [`LocationBridge`] in the shared device
//! layer, re-exported here with the rest of it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dsa_transport::{Connector, Stop};

pub use dsx_hal::location::*;

use crate::follower::{Reconnect, ServiceStarts};
use crate::host_api::{HostApiClient, UNTIL_CLOSED};
use crate::queue::Bell;

/// How long the watcher waits for the service each time it connects.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Gives the location of the host to the caller's Android through the local API until `stop`
/// is set: runs `provider` while the Android wants locations, and sends what it reports. A
/// lost connection stops the provider and is made again as [`Reconnect`] says, so a service
/// that is away wakes nothing until `starts` says it listens.
///
/// A thread of the connection's own waits for the Android's wishes with no time limit; this
/// thread, which runs the provider, sleeps until a wish, a report or the platform's word that
/// the location permission changed ([`LocationProvider::watch_access`]) rings it. Nothing wakes
/// on a timer.
pub fn follow(
    connector: &mut dyn Connector,
    starts: &mut dyn ServiceStarts,
    build: &str,
    provider: &mut dyn LocationProvider,
    stop: &Stop,
    log: &dyn Fn(&str),
) {
    let mut warned = false;
    let mut reach = Reconnect::new(starts);
    while reach.next(stop) {
        let stream = HostApiClient::connect(connector, build, CONNECT_TIMEOUT)
            .and_then(|client| client.watch_location())
            .and_then(|stream| {
                let closer = stream.closer()?;
                let sender = stream.sender()?;
                Ok((stream, closer, sender))
            });
        let (mut stream, closer, mut sender) = match stream {
            Ok(stream) => stream,
            Err(why) => {
                if !warned {
                    let line = format!("location: cannot give Android the location yet: {why}");
                    log(&line);
                    warned = true;
                }
                continue;
            }
        };
        warned = false;
        let bell = Bell::new();
        let (wishes, wished) = crate::queue::channel::<Result<Wanted, String>>();
        wished.ring(&bell);
        let _closing = stop.close_on_stop(closer.clone());
        let _ringing = stop.close_on_stop(bell.closer());
        let mut bridge = LocationBridge::new(&mut *provider);
        bridge.ring_on_reports(&bell);
        std::thread::scope(|scope| {
            let reading = std::thread::Builder::new()
                .name("dsa-location-in".into())
                .spawn_scoped(scope, move || loop {
                    match stream.next(UNTIL_CLOSED) {
                        Ok(None) => {}
                        Ok(Some(wanted)) => {
                            if wishes.send(Ok(wanted)).is_err() {
                                return;
                            }
                        }
                        Err(why) => {
                            let _ = wishes.send(Err(why.to_string()));
                            return;
                        }
                    }
                });
            if let Err(why) = reading {
                log(&format!(
                    "location: could not start the watch's reader: {why}"
                ));
                return;
            }
            let mut last_access = None;
            let mut seen = 0;
            // Set by the platform's watch of the permission, while the service is refused.
            let access_changed = Arc::new(AtomicBool::new(false));
            let mut access_watch: Option<AccessWatch> = None;
            let mut watch_failed = false;
            'connected: loop {
                let mut out = Vec::new();
                for wish in wished.try_iter() {
                    let wanted = match wish {
                        Ok(wanted) => wanted,
                        Err(why) => {
                            if !stop.is_stopped() {
                                log(&format!("location: the service connection ended: {why}"));
                            }
                            break 'connected;
                        }
                    };
                    let was_running = bridge.running();
                    out.extend(bridge.want(wanted));
                    if !was_running && bridge.running() {
                        let every = wanted.interval.as_millis();
                        log(&format!(
                            "location: Android wants it every {every} ms; running"
                        ));
                    } else if was_running && !bridge.running() {
                        log("location: Android wants none; stopped");
                    }
                }
                if bridge.refused() && access_watch.is_none() && !watch_failed {
                    let changed = {
                        let (flag, bell) = (Arc::clone(&access_changed), bell.clone());
                        Box::new(move || {
                            flag.store(true, Ordering::SeqCst);
                            bell.ring();
                        })
                    };
                    match bridge.watch_access(changed) {
                        Ok(watch) => {
                            access_watch = Some(watch);
                            // A switch turned between the refusal and the watch counts too.
                            access_changed.store(true, Ordering::SeqCst);
                        }
                        Err(why) => {
                            watch_failed = true;
                            log(&format!(
                                "location: a change of the location permission cannot be \
                                 followed, so Android must ask again after it: {why}"
                            ));
                        }
                    }
                }
                if access_changed.swap(false, Ordering::SeqCst) && bridge.refused() {
                    out.extend(bridge.retry());
                }
                if !bridge.refused() {
                    // Running, or not wanted: the permission is the service's to report now.
                    access_watch = None;
                    watch_failed = false;
                }
                out.extend(bridge.take());
                for event in out {
                    if let LocationEvent::Status { access, detail } = &event {
                        if last_access != Some(*access) {
                            last_access = Some(*access);
                            log(&status_line(*access, detail));
                        }
                    }
                    if let Err(why) = sender.send(event.to_host_api()) {
                        log(&format!("location: the service connection ended: {why}"));
                        break 'connected;
                    }
                }
                if !bell.wait(&mut seen) {
                    break;
                }
            }
            // The reader ends with the connection.
            closer.close();
        });
        drop(bridge);
        reach.ended();
    }
}

/// How a change of access reads in the log.
fn status_line(access: Access, detail: &str) -> String {
    if detail.is_empty() {
        format!("location: the host's location is {}", access.describe())
    } else {
        format!(
            "location: the host's location is {} ({detail})",
            access.describe()
        )
    }
}
