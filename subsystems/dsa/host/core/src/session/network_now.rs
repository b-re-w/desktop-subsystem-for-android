//! The network Android's apps are on, as the settings show it: the host's own. What connects the
//! host and its DNS servers come from what the session follows for the guest
//! ([`Session::follow_host_connection`]), and the ports from the kernel's process, which says
//! where the guest's programs listen each time that changes ([`Session::serve_listening_ports`]).

use std::collections::BTreeMap;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::thread;

use dsa_protocol::control;
use dsa_protocol::host_api::types::{GuestPort, HostConnectionKind, ListeningPort, LocalhostPorts};
use dsa_protocol::kernel_memory::tell_localhost_ports;
use dsa_transport::{Connection, FrameSender, Listener};
use dsx_api::guest_ports::{self, Choices, Port, Whose};
use dsx_hal::connection::{Carrier, Connection as HostConnection};

use super::{Session, SessionState, Shared};
use crate::host_api::NetworkStatus;
use crate::localhost_ports::{ForgetPorts, OPEN_BY_DEFAULT};

/// What was heard last of the network.
#[derive(Default)]
pub(super) struct NetworkNow {
    /// What the host said connects it, `None` inside when nothing does. Unset until it has.
    connection: Option<Option<HostConnection>>,
    /// Where Android's apps listen, as the kernel said it.
    listening: Vec<ListeningPort>,
    /// The installed apps by package, as the guest listed them.
    apps: BTreeMap<String, App>,
    /// The apps described since that list, for the next one.
    described: BTreeMap<String, App>,
    /// What the user chose for the ports of the apps.
    choices: Choices,
}

/// An installed app, as far as its ports need it.
#[derive(Clone)]
struct App {
    label: String,
    /// The Android user it runs as, which other apps of its maker may share; 0 for one the guest
    /// could not tell.
    uid: u32,
}

/// The way to the kernel's process, which opens and closes the ports.
#[derive(Default)]
pub(super) struct PortsLink {
    sender: Option<Box<dyn FrameSender>>,
    /// What it was told last on this connection.
    told: Option<LocalhostPorts>,
    forget: Option<ForgetPorts>,
}

impl NetworkNow {
    /// The apps that run as `uid`, in package order.
    fn sharing(&self, uid: u32) -> impl Iterator<Item = (&str, &App)> {
        (self.apps.iter())
            .filter(move |(_, app)| uid != 0 && app.uid == uid)
            .map(|(package, app)| (package.as_str(), app))
    }

    /// The package that stands for the port `port` of the Android user `uid`; empty when no
    /// installed app runs as it. Of several that share the user it is the one with a choice, so
    /// that the same choice is changed again, and otherwise the first.
    fn owner(&self, uid: u32, port: Port) -> &str {
        let chosen = |(package, _): &(&str, &App)| self.choices.get(package, port).is_some();
        (self.sharing(uid).find(chosen))
            .or_else(|| self.sharing(uid).next())
            .map_or("", |(package, _)| package)
    }

    /// The names of every app that runs as `uid`: a port opened for one is open for all.
    fn names(&self, uid: u32) -> String {
        let mut names: Vec<&str> = (self.sharing(uid))
            .map(|(_, app)| app.label.as_str())
            .collect();
        names.dedup();
        names.join(", ")
    }

    /// The ports the settings list. `label_of` names an app the guest has not listed yet.
    fn ports(&self, label_of: impl Fn(&str) -> Option<String>) -> Vec<GuestPort> {
        let listening = (self.listening.iter()).filter_map(|one| {
            let port = Port {
                number: one.port.try_into().ok()?,
                udp: one.udp,
            };
            Some(guest_ports::Listener {
                port: port.number,
                udp: port.udp,
                owner: self.owner(one.uid, port).to_owned(),
                name: self.names(one.uid),
                at_localhost: one.at_localhost,
                taken: one.localhost_taken,
            })
        });
        let mut rows = guest_ports::rows(listening, &self.choices, OPEN_BY_DEFAULT, |package| {
            (self.apps.get(package).map(|app| app.uid))
                .map(|uid| self.names(uid))
                .filter(|names| !names.is_empty())
                .or_else(|| self.apps.get(package).map(|app| app.label.clone()))
                .or_else(|| label_of(package))
                .unwrap_or_else(|| package.to_owned())
        });
        for row in &mut rows {
            row.shared = (self.apps.get(&row.owner))
                .is_some_and(|app| self.sharing(app.uid).nth(1).is_some());
        }
        rows
    }

    /// The rule for the kernel's process. A choice for an app the guest has not listed opens
    /// nothing: it is not known yet which programs are that app's.
    fn rule(&self) -> LocalhostPorts {
        let chosen = self.choices.iter().filter_map(|(package, port, choice)| {
            let uid = self.apps.get(package)?.uid;
            (uid != 0).then_some((Whose::User(uid), port, choice))
        });
        guest_ports::rule(chosen, OPEN_BY_DEFAULT)
    }

    /// Takes the guest's list of its installed apps, and says which packages had a choice and are
    /// not installed any more: those a complete list lacks, and those whose user is another, for
    /// they were uninstalled in between.
    fn apps_are(&mut self, list: &control::InstalledApps) -> Vec<String> {
        let mut apps: BTreeMap<String, App> = (list.unlisted_apps.iter())
            .map(|app| {
                let (label, uid) = (app.label.clone(), app.uid);
                (app.package_name.clone(), App { label, uid })
            })
            .collect();
        for package in &list.package_names {
            if let Some(app) = self.described.get(package).or(self.apps.get(package)) {
                apps.insert(package.clone(), app.clone());
            }
        }
        let gone: Vec<String> = (self.choices.owners())
            .filter(
                |package| match (self.apps.get(*package), apps.get(*package)) {
                    (_, None) => list.complete,
                    (Some(before), Some(now)) => {
                        before.uid != 0 && now.uid != 0 && before.uid != now.uid
                    }
                    (None, Some(_)) => false,
                },
            )
            .map(str::to_owned)
            .collect();
        for package in &gone {
            self.choices.forget(package);
        }
        self.described.clear();
        self.apps = apps;
        gone
    }
}

/// Android numbers the users of its programs by so many for each of its own users.
const USERS_APART: u32 = 100_000;

/// Whether the Android user `uid` is an app's: an installed app's, one it shares with others of
/// its maker, or an isolated process's of one. Android's own programs have the numbers below.
fn is_an_apps(uid: u32) -> bool {
    matches!(uid % USERS_APART, 10_000..=19_999 | 20_000..=29_999 | 90_000..=99_999)
}

/// The TCP ports of `listening` that apps listen on, each once and in order.
fn ports_of_apps(listening: &[ListeningPort]) -> Vec<u16> {
    let mut ports: Vec<u16> = (listening.iter())
        .filter(|one| is_an_apps(one.uid) && !one.udp)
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

    fn ports_link(&self) -> MutexGuard<'_, PortsLink> {
        (self.ports_link.lock()).unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the kernel's process the rule for the ports, if it is another than it was told or
    /// `again` asks for it anyway.
    fn tell_ports(&self, again: bool) {
        let mut link = self.ports_link();
        // Made with the link held, so the last one told is the last one made.
        let rule = self.network_now().rule();
        if !again && link.told.as_ref() == Some(&rule) {
            return;
        }
        let Some(sender) = link.sender.as_mut() else {
            return;
        };
        match tell_localhost_ports(&mut **sender, rule.clone()) {
            Ok(()) => link.told = Some(rule),
            // It ended; the next one is told when it connects.
            Err(_) => link.sender = None,
        }
    }

    /// The kernel's process is at the other end of `connection`, and is told the rule for the
    /// ports from now on: it opens none before.
    pub(super) fn ports_link_is(&self, connection: &dyn Connection) {
        let sender = connection.try_clone_sender();
        if sender.is_none() {
            eprintln!(
                "localhost ports: the kernel's connection has no second handle, so no port of \
                 an app opens"
            );
        }
        {
            let mut link = self.ports_link();
            link.sender = sender;
            link.told = None;
        }
        self.tell_ports(false);
    }

    /// The guest described one of its installed apps, for the list that names it next.
    pub(super) fn app_runs_as(&self, app: &control::InstalledApp) {
        let (label, uid) = (app.label.clone(), app.uid);
        (self.network_now().described).insert(app.package_name.clone(), App { label, uid });
    }

    /// The guest listed its installed apps.
    pub(super) fn apps_with_ports_are(&self, list: &control::InstalledApps) {
        let gone = self.network_now().apps_are(list);
        if !gone.is_empty() {
            let forget = self.ports_link().forget.clone();
            if let Some(forget) = forget {
                forget(&gone);
            }
        }
        self.tell_ports(false);
        self.state_bells.ring();
    }

    /// The host is on the internet by `connection`; whoever watches the settings hears of it.
    pub(super) fn connection_is(&self, connection: Option<&HostConnection>) {
        self.network_now().connection = Some(connection.cloned());
        self.state_bells.ring();
    }

    /// The guest's programs listen where `listening` says, and nowhere else.
    fn listening_is(&self, listening: &[ListeningPort]) {
        let apps: Vec<ListeningPort> = (listening.iter())
            .filter(|one| is_an_apps(one.uid))
            .cloned()
            .collect();
        let changed = {
            let mut now = self.network_now();
            let changed = now.listening != apps;
            now.listening = apps;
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
        let installed = |package: &str| {
            let app = self.shared.installed_app(package)?;
            Some(app.label).filter(|label| !label.is_empty())
        };
        let (connection, listening_ports, ports) = {
            let now = self.shared.network_now();
            (
                now.connection.clone()?,
                ports_of_apps(&now.listening),
                now.ports(installed),
            )
        };
        let state = self.state();
        if matches!(state, SessionState::Stopped | SessionState::Stopping) {
            // What the user changed can be changed back while Android does not run.
            return Some(NetworkStatus {
                ports,
                ..NetworkStatus::off()
            });
        }
        let mut status = NetworkStatus {
            mode: NetworkStatus::HOST.into(),
            connection: HostConnectionKind::None,
            listening_ports,
            ports,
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

    /// Has the ports of the guest's apps open at the host's localhost as `choices` says, from now
    /// on: at once where an app listens, and later when one does. One whose port another program
    /// of the host had is tried again.
    pub fn set_localhost_ports(&self, choices: Choices) {
        self.shared.network_now().choices = choices;
        self.shared.tell_ports(true);
        self.shared.state_bells.ring();
    }

    /// Has `forget` told the packages of the choices whose apps the guest does not have any more,
    /// each time its list of apps shows some.
    pub fn forget_localhost_ports_by(&self, forget: ForgetPorts) {
        self.shared.ports_link().forget = Some(forget);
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
        let at = |port, uid| ListeningPort {
            port,
            uid,
            ..Default::default()
        };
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
            // One for datagrams is no port to connect to.
            ListeningPort {
                udp: true,
                ..at(5353, 10_123)
            },
        ];
        assert_eq!(ports_of_apps(&listening), [3000, 4000, 8080, 9090]);
    }
}
