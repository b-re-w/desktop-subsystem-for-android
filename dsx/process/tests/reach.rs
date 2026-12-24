//! Programs of the host reach what a program in the host's container listens on, over the host's
//! own addresses, as other computers reach it over the network: an app that listens, such as
//! LocalSend or KDE Connect, is found by the host's own programs too. The program inside does not
//! reach a program of the host that way.
//!
//! The rule that lets this through is the computer's, and only an administrator may add it, as
//! the host's service is. The test is run on its own, as one.
#![cfg(windows)]

use dsx_process::contain::Container;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::windows::io::FromRawHandle;
use std::time::Duration;
use windows_sys::Win32::System::Pipes::CreatePipe;

const TEST: &str = "fr28_programs_of_the_host_reach_a_listener_in_the_container_over_loopback";
/// Set for the runs of this test that are inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_TO_LISTEN";
/// The port a program of the host listens on, which the run inside tries to reach.
const HOST_PORT: &str = "DSX_TEST_HOST_PORT";
/// Set for the run inside that only listens, and is ended by the test.
const ONLY_LISTEN: &str = "DSX_TEST_ONLY_LISTEN";
/// What the run inside writes to each program that reached it.
const GREETING: &[u8] = b"inside";
/// How long a connection is given before it counts as dropped. Windows drops what it refuses
/// over these addresses without an answer, so a refusal is only seen as none coming.
const DROPPED: Duration = Duration::from_secs(5);

#[test]
#[ignore = "only an administrator may add the rule; the kernel's Windows job runs it as one"]
fn fr28_programs_of_the_host_reach_a_listener_in_the_container_over_loopback() {
    if std::env::var_os(INSIDE).is_some() {
        return inside();
    }
    let name = format!("dsx.test.reach.{}", std::process::id());
    let program = std::env::current_exe().unwrap();
    let programs = program.parent().unwrap();
    let container = Container::open(&name).unwrap();
    container.admit(programs).unwrap();
    // A program of the host that listens on the host's own address, which the program inside
    // must not reach.
    let host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    host.set_nonblocking(true).unwrap();
    // The only test of this program, so nothing else reads the environment meanwhile.
    std::env::set_var(INSIDE, "1");
    std::env::set_var(HOST_PORT, host.local_addr().unwrap().port().to_string());

    let reachable = container.reachable_from_host().unwrap();
    let (said, output) = pipe();
    let input = File::open("NUL").unwrap();
    let arguments = ["--exact", TEST, "--ignored", "--nocapture"];
    let run = container
        .start_into(&program, &arguments, &input, &output)
        .unwrap();
    drop(output);
    let mut said = BufReader::new(said);
    let (v4, v6) = ports(&mut said);
    for at in [
        SocketAddr::from((Ipv4Addr::LOCALHOST, v4)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, v6)),
    ] {
        let mut reached = TcpStream::connect_timeout(&at, DROPPED)
            .unwrap_or_else(|why| panic!("{at} in the container was not reached: {why}"));
        let mut greeting = Vec::new();
        reached.read_to_end(&mut greeting).unwrap();
        assert_eq!(greeting, GREETING, "what {at} said");
    }
    let ended = run.wait().unwrap();
    let mut rest = String::new();
    said.read_to_string(&mut rest).unwrap();
    assert_eq!(ended, 0, "the run inside the container failed:\n{rest}");
    let nobody = host.accept().map(|_| ()).unwrap_err();
    assert_eq!(
        nobody.kind(),
        ErrorKind::WouldBlock,
        "the host's program was reached"
    );

    // Without the rule nothing comes in, so it is what lets programs of the host in, and it goes
    // with what kept it.
    drop(reachable);
    std::env::set_var(ONLY_LISTEN, "1");
    let (said, output) = pipe();
    let run = container
        .start_into(&program, &arguments, &input, &output)
        .unwrap();
    drop(output);
    let (v4, _) = ports(&mut BufReader::new(said));
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, v4));
    let reached = TcpStream::connect_timeout(&at, DROPPED);
    run.end().unwrap();
    run.wait().unwrap();
    container.dismiss(programs).unwrap();
    Container::remove(&name).unwrap();
    assert!(
        reached.is_err(),
        "{at} in the container was reached with no rule"
    );
}

/// The ports the run inside listens on, which it says before it waits for anyone.
fn ports(said: &mut impl BufRead) -> (u16, u16) {
    let mut line = String::new();
    loop {
        line.clear();
        assert_ne!(
            said.read_line(&mut line).unwrap(),
            0,
            "the run inside said no ports"
        );
        if let Some(ports) = line.trim().strip_prefix("ports ") {
            let (v4, v6) = ports.split_once(' ').unwrap();
            return (v4.parse().unwrap(), v6.parse().unwrap());
        }
    }
}

/// The two ends of a pipe, to read from and to write to.
fn pipe() -> (File, File) {
    let (mut read, mut write) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: places of this function's for two handles, which no child inherits.
    let made = unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) };
    assert_ne!(made, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: both handles were just made and nothing else holds them.
    unsafe { (File::from_raw_handle(read), File::from_raw_handle(write)) }
}

/// What the test does from inside the container: it listens on every address, as an app that
/// others find does, and tries to reach the program of the host.
fn inside() {
    let v4 = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let v6 = TcpListener::bind((Ipv6Addr::UNSPECIFIED, 0)).unwrap();
    // The host asks about a program that waits for datagrams too, where it has no rule for it.
    let _datagrams = [
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap(),
        UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).unwrap(),
    ];
    let port = |listener: &TcpListener| listener.local_addr().unwrap().port();
    println!("ports {} {}", port(&v4), port(&v6));
    std::io::stdout().flush().unwrap();
    for listener in [&v4, &v6] {
        let (mut came, _) = listener.accept().unwrap();
        came.write_all(GREETING).unwrap();
    }
    if std::env::var_os(ONLY_LISTEN).is_some() {
        return;
    }
    let host_port: u16 = std::env::var(HOST_PORT).unwrap().parse().unwrap();
    let host = SocketAddr::from((Ipv4Addr::LOCALHOST, host_port));
    let reached = TcpStream::connect_timeout(&host, DROPPED);
    assert!(
        reached.is_err(),
        "the program of the host at {host} was reached from inside"
    );
}
