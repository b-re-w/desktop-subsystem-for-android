//! The host's addresses, as the guest is told of them.
#![cfg(windows)]

use dsx_kernel::networks::Networks;
use std::net::UdpSocket;

/// The address this computer reaches others from, where it does. Nothing is sent.
fn own() -> Option<std::net::IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().unwrap().ip())
}

#[test]
fn fr28_the_guest_is_told_the_address_the_host_reaches_others_from() {
    let networks = Networks::new(|| {});
    let found = networks.now();
    let Some(own) = own() else {
        eprintln!("this computer is on no network");
        return;
    };
    let (network, name) = found
        .iter()
        .find(|(it, _)| it.address == own)
        .expect("the host's own address");
    assert!(network.index > 0 && network.prefix > 0 && network.mtu >= 576);
    assert!(name.len() < 16 && name.ends_with(|it: char| it.is_ascii_digit()));
    assert!(found.iter().all(|(it, _)| !it.address.is_loopback()));
    // Names are the same when asked again, and one name is one network's.
    let again = networks.now();
    for (it, name) in &again {
        assert!(found
            .iter()
            .all(|(other, known)| (other.index == it.index) == (known == name)));
    }
}
