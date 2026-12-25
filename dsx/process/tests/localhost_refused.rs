//! A guest's program, though it goes around the guest's kernel, does not reach the servers that the
//! host's programs have at the host's localhost: the container the guest runs in has no way there.
//!
//! On Linux only the host's administrator attaches what keeps it from them, so the test that is run
//! as one has this too: `fr28_the_guest_reaches_the_network_and_none_of_the_hosts_own_services` of
//! `contain_linux.rs`.
#![cfg(any(windows, target_os = "macos"))]

use dsx_process::contain::Container;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::time::Duration;

const TEST: &str = "fr28_an_app_does_not_reach_the_hosts_localhost";
/// The ports of the host's servers, for the run of this test that is inside the container.
const HOST_PORTS: &str = "DSX_TEST_HOST_PORTS";
/// How long a connection is given before it counts as dropped: Windows says nothing of what it
/// drops.
const DROPPED: Duration = Duration::from_secs(5);
const NOTHING: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
const ADDRESSES: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];

#[test]
fn fr28_an_app_does_not_reach_the_hosts_localhost() {
    if let Ok(ports) = std::env::var(HOST_PORTS) {
        for (ip, port) in ADDRESSES.into_iter().zip(ports.split(' ')) {
            let at = (ip, port.parse().unwrap()).into();
            let reached = TcpStream::connect_timeout(&at, DROPPED);
            assert!(reached.is_err(), "the program inside reached {at}");
        }
        return;
    }
    let servers = ADDRESSES.map(|ip| TcpListener::bind((ip, 0)).unwrap());
    let mut ports = Vec::new();
    for server in &servers {
        let at = server.local_addr().unwrap();
        // The host's own programs reach it.
        drop(TcpStream::connect(at).unwrap());
        server.accept().unwrap();
        server.set_nonblocking(true).unwrap();
        ports.push(at.port().to_string());
    }
    // The only test of this program, so nothing else reads the environment meanwhile.
    std::env::set_var(HOST_PORTS, ports.join(" "));
    let name = format!("dsx.test.localhost.{}", std::process::id());
    let program = std::env::current_exe().unwrap();
    let programs = program.parent().unwrap();
    let container = Container::open(&name).unwrap();
    container.admit(programs).unwrap();
    let input = File::open(NOTHING).unwrap();
    let output = OpenOptions::new().write(true).open(NOTHING).unwrap();
    let run = container
        .start_into(&program, &["--exact", TEST], &input, &output)
        .unwrap();
    let ended = run.wait().unwrap();
    // Windows keeps a container's right to a folder at the folder until it is taken back. On macOS
    // it is the program's own, and has ended with it.
    #[cfg(windows)]
    container.dismiss(programs).unwrap();
    Container::remove(&name).unwrap();
    assert_eq!(ended, 0, "the run inside reached the host, or did not run");
    for server in &servers {
        let nobody = server.accept().map(drop).unwrap_err();
        assert_eq!(nobody.kind(), ErrorKind::WouldBlock);
    }
}
