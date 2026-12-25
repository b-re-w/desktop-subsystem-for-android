//! What Linux and macOS say of the connection they reach the internet by: the network that the
//! way to everywhere else goes through ([`dsx_kernel::networks`]), and what carries it.
//!
//! Which Wi-Fi it is, how well it is heard and what the connection costs are said by each host in
//! its own way (`connection.linux.rs`, `connection.macos.rs`).

use super::{Address, Carrier, Connection, Link, Wake, MOST_BARS};
use dsx_kernel::networks::{Kind, Network, Networks};

#[cfg(target_os = "linux")]
#[path = "connection.linux.rs"]
mod desktop;
#[cfg(target_os = "macos")]
#[path = "connection.macos.rs"]
mod desktop;

/// What the desktop says of a network beside its addresses.
#[derive(Debug, Default)]
struct Said {
    ssid: Option<String>,
    bars: Option<u8>,
    link: Link,
    metered: bool,
}

/// How many bars a signal has: each is a fifth of the way from -100 dBm to -50.
fn bars_of(dbm: i32) -> u8 {
    ((dbm + 100) / 10).clamp(0, MOST_BARS.into()) as u8
}

/// Has the host call when an address, a way, the proxy settings or a DNS server changes.
pub(super) struct Watch {
    networks: Networks,
    proxied: dsx_proxy::host::Proxied,
    dns: crate::dns_servers::DnsServers,
    desktop: desktop::Desktop,
}

impl Watch {
    pub(super) fn new(wake: Wake, user: &str) -> Self {
        Self {
            networks: Networks::new({
                let wake = wake.clone();
                move || wake.wake()
            }),
            proxied: dsx_proxy::host::Proxied::new(user, {
                let wake = wake.clone();
                move || wake.wake()
            }),
            dns: crate::dns_servers::DnsServers::new({
                let wake = wake.clone();
                move || wake.wake()
            }),
            desktop: desktop::Desktop::new(wake),
        }
    }

    pub(super) fn now(&self) -> Option<Connection> {
        let networks: Vec<Network> = (self.networks.now().into_iter())
            .map(|(network, _)| network)
            .collect();
        let (mut found, first) = of_networks(&networks)?;
        let said = self.desktop.now(first.index, first.kind);
        found.ssid = said.ssid;
        found.bars = said.bars;
        found.link = said.link;
        found.metered = said.metered;
        let addresses: Vec<_> = found.addresses.iter().map(|it| it.address).collect();
        found.proxied = self.proxied.now(&addresses);
        found.dns = self.dns.now();
        Some(found)
    }
}

/// The connection by the first of `networks`, which are in the order the host would rather reach
/// the internet by them, that leads anywhere else; else by the first there is. And that network.
fn of_networks(networks: &[Network]) -> Option<(Connection, &Network)> {
    let first = (networks.iter())
        .find(|it| it.gateway.is_some())
        .or(networks.first())?;
    let connection = Connection {
        carrier: match first.kind {
            Kind::Wired => Carrier::Wired,
            Kind::Wifi => Carrier::Wifi,
            Kind::Cellular => Carrier::Cellular,
        },
        ssid: None,
        bars: None,
        link: Link::default(),
        metered: false,
        roaming: false,
        addresses: (networks.iter())
            .filter(|it| it.index == first.index)
            .map(|it| Address {
                address: it.address,
                prefix: it.prefix,
                gateway: it.gateway,
            })
            .collect(),
        mtu: Some(first.mtu),
        proxied: false,
        dns: Vec::new(),
    };
    Some((connection, first))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(index: u32, kind: Kind, address: &str, gateway: Option<&str>) -> Network {
        Network {
            address: address.parse().unwrap(),
            prefix: 24,
            index,
            mtu: 1500,
            kind,
            gateway: gateway.map(|it| it.parse().unwrap()),
            temporary: false,
            deprecated: false,
        }
    }

    #[test]
    fn fr28_the_connection_is_the_network_the_way_out_goes_through() {
        // A network of virtual computers only, then the Wi-Fi that leads out.
        let networks = [
            network(3, Kind::Wired, "172.17.0.1", None),
            network(5, Kind::Wifi, "192.168.0.7", Some("192.168.0.1")),
            network(5, Kind::Wifi, "192.168.0.8", Some("192.168.0.1")),
        ];
        let (found, first) = of_networks(&networks).unwrap();
        assert_eq!(first.index, 5);
        assert_eq!(found.carrier, Carrier::Wifi);
        assert_eq!(found.addresses.len(), 2);
        let (found, _) = of_networks(&networks[..1]).unwrap();
        assert_eq!(found.carrier, Carrier::Wired);
        assert!(of_networks(&[]).is_none());
    }

    #[test]
    fn fr28_a_signal_has_the_bars_the_guest_makes_a_strength_of() {
        let bars: Vec<_> = [-120, -100, -91, -90, -57, -50, -30].map(bars_of).into();
        assert_eq!(bars, [0, 0, 0, 1, 4, 5, 5]);
    }
}
