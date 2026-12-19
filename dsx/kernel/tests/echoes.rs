//! Echo requests of ICMP that leave the guest through the host, as `ping` sends them.
#![cfg(windows)]

use dsx_kernel::echoes::{Request, What, AGAIN};
use dsx_kernel::links::{Links, MADE, SPACE};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::NetworkManagement::IpHelper::{Icmp6CreateFile, IcmpCreateFile};

const SOON: Duration = Duration::from_secs(10);

fn links() -> (Links, Receiver<()>) {
    let (raise, raised) = channel();
    let raise = std::sync::Mutex::new(raise);
    let links = Links::new(&[], move || {
        let _ = raise.lock().unwrap().send(());
    });
    (links, raised)
}

/// A handle for echo requests, as a guest process opens one.
fn handle(ipv6: bool) -> usize {
    // SAFETY: the calls take nothing.
    let handle = unsafe {
        if ipv6 {
            Icmp6CreateFile()
        } else {
            IcmpCreateFile()
        }
    };
    assert_ne!(handle, INVALID_HANDLE_VALUE);
    handle as usize
}

#[test]
fn fr28_an_echo_request_through_the_host_comes_back_answered() {
    let (links, raised) = links();
    for at in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        let link = links.echoes(handle(at.is_ipv6()), at.is_ipv6()).unwrap();
        assert_eq!(links.state(link), MADE | SPACE);
        // Asking in vain has the host tell of what comes next.
        assert_eq!(links.echoed(link), Err(AGAIN));
        let request = Request {
            to: SocketAddr::new(at, 0),
            sequence: 7,
            hops: 64,
            tos: 0,
            whole: false,
        };
        links.echo(link, &request, b"from the guest").unwrap();
        raised.recv_timeout(SOON).expect("nobody was told");
        let came = links.echoed(link).unwrap();
        assert_eq!(came.what, What::Reply);
        assert_eq!((came.from.ip(), came.to.ip()), (at, at));
        assert_eq!(came.sequence, 7);
        assert_eq!(came.bytes, b"from the guest");
        // Only one came, and the next is told of again.
        assert_eq!(links.echoed(link), Err(AGAIN));
        links.close(link);
        while links.news(&mut [0; 4]) > 0 {}
    }
}

#[test]
fn fr28_echo_requests_of_a_socket_that_is_gone_go_nowhere() {
    let (links, _raised) = links();
    let link = links.echoes(handle(false), false).unwrap();
    links.close(link);
    let request = Request {
        to: (Ipv4Addr::LOCALHOST, 0).into(),
        sequence: 1,
        hops: 64,
        tos: 0,
        whole: false,
    };
    assert!(links.echo(link, &request, b"late").is_err());
    assert!(links.echoed(link).is_err());
}
