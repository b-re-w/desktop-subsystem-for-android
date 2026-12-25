//! The network Android's apps are on, as the settings show it: the host's own. What connects the
//! host and its DNS servers come from what the session follows for the guest
//! ([`Session::follow_host_connection`]), and the ports from the kernel's process, which says
//! where the guest's programs listen each time that changes ([`Session::serve_listening_ports`]).

use std::sync::{Arc, MutexGuard};
use std::thread;

use dsa_protocol::host_api::types::{HostConnectionKind, ListeningPort};
use dsa_transport::Listener;
use dsx_hal::connection::{Carrier, Connection as HostConnection};

use super::{Session, SessionState, Shared};
use crate::host_api::NetworkStatus;

/// What was heard last of the network.
#[derive(Default)]
pub(super) struct NetworkNow {
    /// What the host said connects it, `None` inside when nothing does. Unset until it has.
    connection: Option<Option<HostConnection>>,
    /// The ports Android's apps listen on, each once and in order.
    ports: Vec<u16>,
}

/// Android numbers the users of its programs by so many for each of its own users.
const USERS_APART: u32 = 100_000;

/// Whether the Android user `uid` is an app's: an installed app's, one it shares with others of
/// its maker, or an isolated process's of one. Android's own programs have the numbers below.
fn is_an_apps(uid: u32) -> bool {
    matches!(uid % USERS_APART, 10_000..=19_999 | 20_000..=29_999 | 90_000..=99_999)
}

/// The ports of `listening` that apps listen on, each once and in order.
fn ports_of_apps(listening: &[ListeningPort]) -> Vec<u16> {
    let mut ports: Vec<u16> = (listening.iter())
        .filter(|one| is_an_apps(one.uid))
        .filter_map(|one| one.port.try_into().ok())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

impl Shared {
    fn network_now(&self) -> MutexGuard<'_, NetworkNow> {
        self.network_now.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The host is on the internet by `connection`; whoever watches the settings hears of it.
    pub(super) fn connection_is(&self, connection: Option<&HostConnection>) {
        self.network_now().connection = Some(connection.cloned());
        self.state_bells.ring();
    }

    /// The guest's programs listen where `listening` says, and nowhere else.
    fn listening_is(&self, listening: &[ListeningPort]) {
        let ports = ports_of_apps(listening);
        let changed = {
            let mut now = self.network_now();
            let changed = now.ports != ports;
            now.ports = ports;
            changed
        };
        if changed {
            self.state_bells.ring();
        }
    }
}

impl Session {
    /// The host's network as Android's apps are on it now: off while Android does not run.
    /// `None` where the session does not follow the host's connection.
    pub fn network(&self) -> Option<NetworkStatus> {
        let (connection, listening_ports) = {
            let now = self.shared.network_now();
            (now.connection.clone()?, now.ports.clone())
        };
        let state = self.state();
        if matches!(state, SessionState::Stopped | SessionState::Stopping) {
            return Some(NetworkStatus::off());
        }
        let mut status = NetworkStatus {
            mode: NetworkStatus::HOST.into(),
            connection: HostConnectionKind::None,
            listening_ports,
            ..NetworkStatus::default()
        };
        // Each of the guest's programs is a process of this host, which asks this host's
        // resolver for the program's names.
        if state != SessionState::Starting {
            status.dns_resolver = NetworkStatus::DNS_HOST.into();
        }
        if let Some(connection) = connection {
            status.connection = match connection.carrier {
                Carrier::Wired => HostConnectionKind::Wired,
                Carrier::Wifi => HostConnectionKind::Wifi,
                Carrier::Cellular => HostConnectionKind::Cellular,
            };
            status.dns_servers = connection.dns.iter().map(ToString::to_string).collect();
            let addresses = &connection.addresses;
            status.addresses = addresses.iter().map(|it| it.address.to_string()).collect();
            status.gateway = (addresses.iter().find_map(|it| it.gateway))
                .map(|it| it.to_string())
                .unwrap_or_default();
        }
        Some(status)
    }

    /// Takes the kernel's process's connection on `listener`, over which it says where the
    /// guest's programs listen for connections, now and each time it changes. They listen nowhere
    /// once it ends. The kernel connects again when it starts again.
    pub fn serve_listening_ports(&self, mut listener: Box<dyn Listener>, build: &str) {
        let shared = Arc::clone(&self.shared);
        let build = build.to_owned();
        let spawned = thread::Builder::new()
            .name("dsa-listening-ports".into())
            .spawn(move || {
                let stop = shared.log_port_stop.clone();
                let ended = crate::accept_wait::accept_until_stopped(
                    &mut *listener,
                    &stop,
                    |error| eprintln!("listening ports: the kernel cannot connect: {error}"),
                    // One kernel runs at a time, and the next connects once this one is gone.
                    |connection, _hold| {
                        dsa_protocol::listening_ports::hear(
                            connection,
                            &build,
                            &mut |ports| shared.listening_is(&ports),
                            &|line: &str| eprintln!("{line}"),
                        );
                        shared.listening_is(&[]);
                    },
                );
                if let Err(error) = ended {
                    eprintln!("listening ports: the kernel can connect no more: {error}");
                }
            });
        if let Err(error) = spawned {
            eprintln!("listening ports: the kernel's channel cannot be served: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr28_only_the_ports_apps_listen_on_are_shown_each_once_in_order() {
        let at = |port, uid| ListeningPort { port, uid };
        let listening = [
            at(9090, 10_123),
            // adbd, system_server and netd.
            at(5555, 2000),
            at(5037, 1000),
            at(53, 0),
            // IPv4 and IPv6 of one app, a second Android user's app, an isolated process.
            at(8080, 10_123),
            at(8080, 10_123),
            at(3000, 1_010_200),
            at(4000, 99_001),
        ];
        assert_eq!(ports_of_apps(&listening), [3000, 4000, 8080, 9090]);
    }
}
