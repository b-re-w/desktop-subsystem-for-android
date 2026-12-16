//! The host's addresses, as the guest is told of them.
#![cfg(windows)]

use dsx_kernel::networks::Networks;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use windows_sys::Win32::Networking::WinSock::{
    closesocket, connect, getsockname, socket, AF_INET, IN_ADDR, IN_ADDR_0, SOCKADDR_IN, SOCK_DGRAM,
};

/// The address this computer reaches others from, where it does. Nothing is sent, and the host
/// chooses the socket's address, so nobody is asked whether others may reach it.
fn own() -> Option<IpAddr> {
    let to = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: 9u16.to_be(),
        sin_addr: IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: u32::from_ne_bytes([192, 0, 2, 1]),
            },
        },
        sin_zero: [0; 8],
    };
    let mut here = to;
    let mut length = size_of_val(&here) as i32;
    // It has this process ready for sockets.
    drop(UdpSocket::bind("127.0.0.1:0").unwrap());
    // SAFETY: addresses as long as is said, and a socket of this function's.
    let found = unsafe {
        let socket = socket(AF_INET.into(), SOCK_DGRAM, 0);
        let found = connect(socket, (&raw const to).cast(), length) == 0
            && getsockname(socket, (&raw mut here).cast(), &mut length) == 0;
        closesocket(socket);
        found
    };
    // SAFETY: the host wrote an IPv4 address.
    found.then(|| Ipv4Addr::from(unsafe { here.sin_addr.S_un.S_addr }.to_ne_bytes()).into())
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
