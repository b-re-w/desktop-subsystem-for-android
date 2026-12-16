//! Datagrams to a group, over the host's sockets. All of it stays on the loopback, so nobody is
//! asked whether others may reach the test.
#![cfg(windows)]

use dsx_kernel::datagrams::{Wanted, AGAIN};
use dsx_kernel::links::{Group, Links, Setting};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::Duration;
use windows_sys::Win32::Networking::WinSock::{
    WSASocketW, AF_INET, AF_INET6, INVALID_SOCKET, SOCK_DGRAM, WSA_FLAG_NO_HANDLE_INHERIT,
    WSA_FLAG_OVERLAPPED,
};

/// The host's number for its loopback.
const LOOPBACK: u32 = 1;
const SOON: Duration = Duration::from_secs(10);

/// A socket as a guest process makes one.
fn socket(ipv6: bool) -> usize {
    let family = if ipv6 { AF_INET6 } else { AF_INET };
    // SAFETY: the call takes values only.
    let socket = unsafe {
        WSASocketW(
            family.into(),
            SOCK_DGRAM,
            0,
            std::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    assert_ne!(socket, INVALID_SOCKET);
    socket
}

fn receive(links: &Links, link: u64, raised: &Receiver<()>) -> (Vec<u8>, SocketAddr) {
    let mut room = [0; 64];
    loop {
        match links.receive(link, &mut room) {
            Ok((length, from)) => return (room[..length].to_vec(), from),
            Err(AGAIN) => raised.recv_timeout(SOON).expect("something came"),
            Err(error) => panic!("receiving failed with {error}"),
        }
    }
}

fn a_member_hears(at: IpAddr, group: IpAddr) {
    // It has this process ready for sockets.
    drop(UdpSocket::bind("127.0.0.1:0").unwrap());
    let (raise, raised) = channel();
    let raise = Mutex::new(raise);
    let links = Links::new(&[], move || {
        let _ = raise.lock().unwrap().send(());
    });
    let ipv6 = at.is_ipv6();
    let link = links
        .datagrams(socket(ipv6), (at, 0).into(), Wanted::default())
        .unwrap();
    links.group(link, group, LOOPBACK, true).unwrap();
    links.set(
        link,
        Setting::Group(Group {
            ipv6,
            network: LOOPBACK,
            hops: 1,
            here: true,
        }),
    );
    let here = links.here(link).unwrap();
    links
        .send(link, Some((group, here.port()).into()), b"anyone?")
        .unwrap();
    let (came, from) = receive(&links, link, &raised);
    assert_eq!(came, b"anyone?");
    assert_eq!((from.ip(), from.port()), (at, here.port()));
    links.group(link, group, LOOPBACK, false).unwrap();
    // It is no member any more.
    assert!(links.group(link, group, LOOPBACK, false).is_err());
    links.close(link);
}

#[test]
fn fr28_a_member_of_a_group_hears_what_is_sent_to_it() {
    a_member_hears(
        Ipv4Addr::LOCALHOST.into(),
        Ipv4Addr::new(239, 255, 77, 77).into(),
    );
}

#[test]
fn fr28_a_member_of_an_ipv6_group_hears_what_is_sent_to_it() {
    a_member_hears(
        Ipv6Addr::LOCALHOST.into(),
        "ff02::4d4d".parse::<Ipv6Addr>().unwrap().into(),
    );
}
