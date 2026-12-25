//! Which of the guest's ports the host's programs reach at localhost, as the host's service says
//! it ([`dsx_protocol::kernel_memory::answer`]), and what the service hears of each port.

use dsx_kernel::listens::{AtLocalhost, Listening};
use dsx_kernel::localhost::{Every, Nothing, Owner, Protocol, Rule, Rules};
use dsx_protocol::host_api::types::{ListeningPort, LocalhostPorts};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

/// The rule until the service gives one: every port where `every` asks for that, and otherwise
/// none, as what the user chose is not known yet. `None` where no rule is asked for and no service
/// is there to give one, so that all is as the host has it by itself.
pub fn at_first(every: bool, service: bool) -> Option<Rules> {
    let rule: Arc<dyn Rule> = match (every, service) {
        (true, _) => Arc::new(Every),
        (false, true) => Arc::new(Nothing),
        (false, false) => return None,
    };
    Some(Rules::new(rule))
}

/// The rule the service gave.
#[derive(Debug, Default)]
pub struct Given {
    open_by_default: bool,
    /// By the user and the port: the host's port, or `None` for one that is shut.
    of_users: BTreeMap<(u32, Port), Option<u16>>,
    /// The same by the control group, whatever the user.
    of_groups: BTreeMap<String, BTreeMap<Port, Option<u16>>>,
}

/// Its number, and whether it is of UDP.
type Port = (u16, bool);

impl Given {
    /// What names no port that there is is left out.
    pub fn new(said: LocalhostPorts) -> Given {
        let mut given = Given {
            open_by_default: said.open_by_default,
            ..Given::default()
        };
        for one in said.ports {
            let port = |port: u32| u16::try_from(port).ok().filter(|port| *port != 0);
            let Some(guests) = port(one.port) else {
                continue;
            };
            let guests = (guests, one.udp);
            let hosts = port(one.host_port).filter(|_| one.open);
            if one.group.is_empty() {
                given.of_users.insert((one.uid, guests), hosts);
            } else {
                (given.of_groups.entry(one.group).or_default()).insert(guests, hosts);
            }
        }
        given
    }
}

impl Rule for Given {
    fn port(&self, owner: &Owner, protocol: Protocol, at: SocketAddr) -> Option<u16> {
        let port = (at.port(), protocol == Protocol::Udp);
        (self.of_groups.get(&owner.group))
            .and_then(|ports| ports.get(&port))
            .or_else(|| self.of_users.get(&(owner.user, port)))
            .copied()
            .unwrap_or_else(|| self.open_by_default.then_some(at.port()))
    }
}

/// What the service hears of `one`.
pub fn told(one: Listening) -> ListeningPort {
    let (localhost_port, localhost_taken) = match one.localhost {
        AtLocalhost::Not => (0, false),
        AtLocalhost::At(port) => (port, false),
        AtLocalhost::Taken(_) => (0, true),
    };
    ListeningPort {
        port: one.port.into(),
        uid: one.user,
        group: one.program.group,
        program: one.program.name,
        at_localhost: one.for_localhost,
        localhost_port: localhost_port.into(),
        localhost_taken,
        udp: one.protocol == Protocol::Udp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsx_kernel::listens::Program;
    use dsx_protocol::host_api::types::LocalhostPort;
    use std::net::Ipv4Addr;

    fn asked(rule: &dyn Rule, user: u32, group: &str, port: u16) -> Option<u16> {
        asked_of(rule, user, group, Protocol::Tcp, port)
    }

    fn asked_of(
        rule: &dyn Rule,
        user: u32,
        group: &str,
        protocol: Protocol,
        port: u16,
    ) -> Option<u16> {
        let group = group.to_owned();
        let at = (Ipv4Addr::LOCALHOST, port).into();
        rule.port(&Owner { user, group }, protocol, at)
    }

    fn port(uid: u32, group: &str, port: u32, open: bool, host_port: u32) -> LocalhostPort {
        LocalhostPort {
            uid,
            group: group.to_owned(),
            port,
            open,
            host_port,
            udp: false,
        }
    }

    #[test]
    fn x_fr7_a_port_of_udp_is_not_the_one_of_tcp() {
        let udp = |port| LocalhostPort { udp: true, ..port };
        let given = Given::new(LocalhostPorts {
            open_by_default: false,
            ports: vec![
                port(10_123, "", 53, true, 53),
                udp(port(0, "ubuntu", 53, true, 5353)),
            ],
        });
        for (group, tcp, udp) in [("apps", Some(53), None), ("ubuntu", Some(53), Some(5353))] {
            assert_eq!(asked(&given, 10_123, group, 53), tcp, "{group}");
            let of_udp = asked_of(&given, 10_123, group, Protocol::Udp, 53);
            assert_eq!(of_udp, udp, "{group}");
        }
    }

    #[test]
    fn fr28_only_the_port_of_the_app_the_user_opened_is_at_localhost() {
        let given = Given::new(LocalhostPorts {
            open_by_default: false,
            ports: vec![
                port(10_123, "", 8080, true, 9090),
                port(10_123, "", 8081, false, 8081),
                // No ports at all.
                port(10_123, "", 0, true, 80),
                port(10_123, "", 70_000, true, 80),
                port(10_123, "", 8082, true, 70_000),
            ],
        });
        // An app runs in a control group of Android's own.
        assert_eq!(asked(&given, 10_123, "apps", 8080), Some(9090));
        assert_eq!(asked(&given, 10_124, "apps", 8080), None, "another app");
        for shut in [8081, 8082, 8083] {
            assert_eq!(asked(&given, 10_123, "apps", shut), None, "{shut}");
        }
    }

    #[test]
    fn x_fr7_a_group_has_its_own_ports_whatever_the_user_and_the_rest_is_open() {
        let given = Given::new(LocalhostPorts {
            open_by_default: true,
            ports: vec![port(0, "ubuntu", 3000, false, 3000)],
        });
        assert_eq!(asked(&given, 0, "ubuntu", 3000), None);
        assert_eq!(asked(&given, 1000, "ubuntu", 3000), None);
        assert_eq!(asked(&given, 1000, "debian", 3000), Some(3000));
        assert_eq!(asked(&given, 1000, "ubuntu", 3001), Some(3001));
    }

    #[test]
    fn fr28_nothing_is_open_until_the_service_says_what_the_user_chose() {
        assert!(at_first(false, false).is_none());
        assert!(at_first(false, true).is_some());
        assert!(at_first(true, true).is_some());
    }

    #[test]
    fn fr28_the_service_hears_of_a_port_that_another_program_has() {
        let one = |localhost| Listening {
            port: 8080,
            protocol: Protocol::Udp,
            user: 10_123,
            for_localhost: true,
            localhost,
            program: Program {
                group: "apps".into(),
                name: "server".into(),
            },
        };
        let shut = ListeningPort {
            port: 8080,
            uid: 10_123,
            group: "apps".into(),
            program: "server".into(),
            at_localhost: true,
            localhost_port: 0,
            localhost_taken: false,
            udp: true,
        };
        assert_eq!(told(one(AtLocalhost::Not)), shut);
        let open = ListeningPort {
            localhost_port: 9090,
            ..shut.clone()
        };
        assert_eq!(told(one(AtLocalhost::At(9090))), open);
        let taken = ListeningPort {
            localhost_taken: true,
            ..shut
        };
        assert_eq!(told(one(AtLocalhost::Taken(9090))), taken);
    }
}
