//! What Linux and macOS say of the connection they reach the internet by: the network that the
//! way to everywhere else goes through ([`dsx_kernel::networks`]), and what carries it.
//!
//! The name of a Wi-Fi network, its signal and what the connection costs are not told: the
//! desktop's own services know them, and they are none of these.

use super::{Address, Carrier, Connection, Link, Wake};
use dsx_kernel::networks::{Kind, Network, Networks};

/// Has the host call when an address, a way, the proxy settings or a DNS server changes.
pub(super) struct Watch {
    networks: Networks,
    proxied: dsx_proxy::host::Proxied,
    dns: crate::dns_servers::DnsServers,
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
            dns: crate::dns_servers::DnsServers::new(move || wake.wake()),
        }
    }

    pub(super) fn now(&self) -> Option<Connection> {
        let networks: Vec<Network> = (self.networks.now().into_iter())
            .map(|(network, _)| network)
            .collect();
        let mut found = of_networks(&networks)?;
        let addresses: Vec<_> = found.addresses.iter().map(|it| it.address).collect();
        found.proxied = self.proxied.now(&addresses);
        found.dns = self.dns.now();
        Some(found)
    }
}

/// The connection by the first of `networks`, which are in the order the host would rather reach
/// the internet by them, that leads anywhere else; else by the first there is.
fn of_networks(networks: &[Network]) -> Option<Connection> {
    let first = (networks.iter())
        .find(|it| it.gateway.is_some())
        .or(networks.first())?;
    Some(Connection {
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
    })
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
        let found = of_networks(&networks).unwrap();
        assert_eq!(found.carrier, Carrier::Wifi);
        assert_eq!(found.addresses.len(), 2);
        assert_eq!(of_networks(&networks[..1]).unwrap().carrier, Carrier::Wired);
        assert_eq!(of_networks(&[]), None);
    }
}
