//! A program in the host's container on Linux: it runs, writes where it was let in, and is
//! refused the user's other files, the host's processes, the host's abstract Unix sockets and new
//! namespaces. It is on the host's network exactly where Landlock keeps it from those sockets.
#![cfg(target_os = "linux")]

use dsx_process::contain::Container;
use std::path::PathBuf;

const TEST: &str = "fr52_a_program_in_the_linux_container_is_refused_what_it_was_not_let_into";
/// Set for the run of this test that is inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_THE_CONTAINER";
/// The network namespace of the run outside.
const HOST_NETWORK: &str = "DSX_TEST_HOST_NETWORK";
/// The Landlock ABI that scopes abstract Unix sockets.
const SCOPED_ABI: i64 = 6;

fn folders() -> (PathBuf, PathBuf) {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("contain-linux");
    (base.join("shared"), base.join("kept"))
}

/// The network namespace this process is in.
fn network() -> String {
    let link = std::fs::read_link("/proc/self/ns/net").unwrap();
    link.to_string_lossy().into_owned()
}

/// The Landlock ABI of the host.
fn landlock_abi() -> i64 {
    // SAFETY: a query with no ruleset (LANDLOCK_CREATE_RULESET_VERSION).
    unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u8>(),
            0usize,
            1u32,
        )
    }
}

/// The abstract Unix address the run outside listens on, and its length.
fn abstract_address() -> (libc::sockaddr_un, libc::socklen_t) {
    let name = format!("\0dsx-test-abstract-{}", std::process::id());
    let name = match std::env::var(INSIDE) {
        // Inside, its own id is 1: the name comes from the run outside.
        Ok(outside) if outside != "1" => format!("\0dsx-test-abstract-{outside}"),
        _ => name,
    };
    // SAFETY: a zeroed address is valid.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (to, from) in address.sun_path.iter_mut().zip(name.as_bytes()) {
        *to = *from as libc::c_char;
    }
    let length = std::mem::size_of::<libc::sa_family_t>() + name.len();
    (address, length as libc::socklen_t)
}

#[test]
fn fr52_a_program_in_the_linux_container_is_refused_what_it_was_not_let_into() {
    if std::env::var_os(INSIDE).is_some() {
        return inside();
    }
    let (shared, kept) = folders();
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("secret"), b"not for the container").unwrap();
    let _ = std::fs::remove_file(shared.join("written"));
    // A socket of the host's that nothing inside may reach.
    let (address, length) = abstract_address();
    // SAFETY: plain calls with plain values and this frame's address.
    let listening = unsafe {
        let socket = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        assert!(socket >= 0);
        assert_eq!(
            libc::bind(socket, std::ptr::from_ref(&address).cast(), length),
            0
        );
        assert_eq!(libc::listen(socket, 1), 0);
        socket
    };
    // Read before the container starts, by this test's only thread that sets them.
    std::env::set_var(INSIDE, std::process::id().to_string());
    std::env::set_var(HOST_NETWORK, network());
    let container = Container::open("dsx-test").unwrap();
    container.admit_writing(&shared).unwrap();
    let program = std::env::current_exe().unwrap();
    let run = container
        .start(
            &program,
            &[TEST, "--exact", "--nocapture", "--test-threads=1"],
        )
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    assert_eq!(run.wait().unwrap(), 0, "the run inside failed");
    assert_eq!(
        std::fs::read(shared.join("written")).unwrap(),
        b"from inside"
    );
    // SAFETY: the socket is this test's own.
    unsafe { libc::close(listening) };
}

fn inside() {
    let (shared, kept) = folders();
    std::fs::write(shared.join("written"), b"from inside").expect("the shared folder");
    let refused = std::fs::read(kept.join("secret"));
    assert!(refused.is_err(), "a file outside was read");
    // The program is the first of its own processes.
    assert_eq!(std::process::id(), 1);
    // The host's network where Landlock scopes the abstract sockets, else one of its own.
    let on_host_network = network() == std::env::var(HOST_NETWORK).unwrap();
    assert_eq!(
        on_host_network,
        landlock_abi() >= SCOPED_ABI,
        "the container's network"
    );
    let (address, length) = abstract_address();
    // SAFETY: plain calls with plain values.
    unsafe {
        assert_ne!(
            libc::unshare(libc::CLONE_NEWUSER),
            0,
            "a namespace was made"
        );
        assert_ne!(libc::unshare(libc::CLONE_NEWNS), 0, "a namespace was made");
        let socket = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        assert!(socket >= 0);
        let reached = libc::connect(socket, std::ptr::from_ref(&address).cast(), length);
        assert_ne!(reached, 0, "an abstract socket of the host's was reached");
        libc::close(socket);
        assert_eq!(
            libc::socket(libc::AF_NETLINK, libc::SOCK_RAW, 0),
            -1,
            "a netlink socket was made"
        );
    }
}
