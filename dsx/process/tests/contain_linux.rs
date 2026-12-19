//! A program in the host's container on Linux: it runs, writes where it was let in, and is
//! refused the user's other files, the host's processes, the network and new namespaces.
#![cfg(target_os = "linux")]

use dsx_process::contain::Container;
use std::path::PathBuf;

const TEST: &str = "fr52_a_program_in_the_linux_container_is_refused_what_it_was_not_let_into";
/// Set for the run of this test that is inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_THE_CONTAINER";

fn folders() -> (PathBuf, PathBuf) {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("contain-linux");
    (base.join("shared"), base.join("kept"))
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
    // Read before the container starts, by this test's only thread that sets it.
    std::env::set_var(INSIDE, "1");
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
}

fn inside() {
    let (shared, kept) = folders();
    std::fs::write(shared.join("written"), b"from inside").expect("the shared folder");
    let refused = std::fs::read(kept.join("secret"));
    assert!(refused.is_err(), "a file outside was read");
    // The program is the first of its own processes.
    assert_eq!(std::process::id(), 1);
    // SAFETY: plain calls with plain values.
    unsafe {
        assert_ne!(
            libc::unshare(libc::CLONE_NEWUSER),
            0,
            "a namespace was made"
        );
        assert_ne!(libc::unshare(libc::CLONE_NEWNS), 0, "a namespace was made");
        let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        assert!(socket >= 0);
        let address = libc::sockaddr_in {
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: 53u16.to_be(),
            sin_addr: libc::in_addr {
                s_addr: u32::from_be_bytes([192, 0, 2, 1]).to_be(),
            },
            sin_zero: [0; 8],
        };
        let reached = libc::connect(
            socket,
            std::ptr::from_ref(&address).cast(),
            std::mem::size_of_val(&address) as libc::socklen_t,
        );
        assert_ne!(reached, 0, "a network was reached");
        assert_eq!(
            libc::socket(libc::AF_NETLINK, libc::SOCK_RAW, 0),
            -1,
            "a netlink socket was made"
        );
    }
}
