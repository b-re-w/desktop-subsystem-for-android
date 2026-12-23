//! The DNS servers the host's own resolver asks, which answer for the guest's apps too: the
//! guest's lookups go to the host's resolver.
//!
//! The host says when they changed; nothing asks it on a timer. How it is asked is its own
//! (`dns_servers.mingw.rs`, `dns_servers.linux.rs`, `dns_servers.macos.rs`).

use std::net::IpAddr;

#[cfg(windows)]
#[path = "dns_servers.mingw.rs"]
mod host;
#[cfg(target_os = "linux")]
#[path = "dns_servers.linux.rs"]
mod host;
#[cfg(target_os = "macos")]
#[path = "dns_servers.macos.rs"]
mod host;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod host {
    //! No guest process runs on these hosts yet, so nobody asks.
    use std::net::IpAddr;

    pub(super) struct Watch;

    impl Watch {
        pub(super) fn new(_: Box<dyn Fn() + Send + Sync>) -> std::io::Result<Self> {
            Ok(Self)
        }
    }

    pub(super) fn now() -> std::io::Result<Vec<IpAddr>> {
        Ok(Vec::new())
    }
}

/// The host's DNS servers, followed until this is dropped.
pub struct DnsServers {
    /// `None` when the host tells of no change.
    _watch: Option<host::Watch>,
}

impl DnsServers {
    /// `changed` is called, on a thread of the host's, when [`DnsServers::now`] may say something
    /// else than before.
    pub fn new(changed: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            _watch: host::Watch::new(Box::new(changed))
                .inspect_err(|why| eprintln!("connection: the DNS servers are not followed: {why}"))
                .ok(),
        }
    }

    /// The servers, the one that is asked first at the start, each once.
    pub fn now(&self) -> Vec<IpAddr> {
        match host::now() {
            Ok(found) => each_once(found),
            Err(why) => {
                eprintln!("connection: the DNS servers cannot be read: {why}");
                Vec::new()
            }
        }
    }
}

/// `servers` in their order without those that came before.
fn each_once(servers: Vec<IpAddr>) -> Vec<IpAddr> {
    let mut kept: Vec<IpAddr> = Vec::with_capacity(servers.len());
    for server in servers {
        if !kept.contains(&server) {
            kept.push(server);
        }
    }
    kept
}

/// The servers a `resolv.conf` names.
#[cfg(any(target_os = "linux", test))]
fn of_resolv_conf(text: &str) -> Vec<IpAddr> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            if words.next()? != "nameserver" {
                return None;
            }
            // A link-local server is written with its interface after a `%`.
            words.next()?.split('%').next()?.parse().ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr28_the_dns_servers_are_told_in_the_order_they_are_asked_each_once() {
        let text = "# made by a program\nsearch home\nnameserver 192.168.0.1\n\
                    nameserver fe80::1%eth0\noptions edns0\nnameserver 192.168.0.1\n";
        let expected: Vec<IpAddr> =
            vec!["192.168.0.1".parse().unwrap(), "fe80::1".parse().unwrap()];
        assert_eq!(each_once(of_resolv_conf(text)), expected);
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn fr28_the_host_says_its_dns_servers() {
        // Which there are depends on the computer; that it is asked and watched does not.
        assert!(host::now().is_ok());
        assert!(host::Watch::new(Box::new(|| {})).is_ok());
    }
}
