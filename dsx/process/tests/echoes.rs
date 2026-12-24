//! A program in the host's container pings, over IPv4 and IPv6, through the process that started
//! the container: Windows refuses it the functions that send an echo request.
#![cfg(windows)]

use dsx_kernel::echoes::{asker, serve, Answer, Request, What, OPTIONS};
use dsx_process::contain::Container;
use dsx_process::echoes::{open, Echoes};
use std::fs::File;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::windows::io::FromRawHandle;
use std::sync::mpsc::channel;
use std::time::Duration;
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;

const TEST: &str = "fr28_a_program_in_the_container_pings_over_ipv4_and_ipv6";
/// Set for the run of this test that is inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_TO_PING";
/// Set for the run inside for which nobody sends.
const NOBODY: &str = "DSX_TEST_NOBODY_SENDS";
const SOON: Duration = Duration::from_secs(10);

#[test]
fn fr28_a_program_in_the_container_pings_over_ipv4_and_ipv6() {
    if std::env::var_os(INSIDE).is_some() {
        return inside();
    }
    let name = format!("dsx.test.echoes.{}", std::process::id());
    let program = std::env::current_exe().unwrap();
    let programs = program.parent().unwrap();
    let container = Container::open(&name).unwrap();
    // The only test of this program, so nothing else reads the environment meanwhile.
    std::env::set_var(INSIDE, "1");
    let run = || {
        container
            .start(&program, &["--exact", TEST, "--nocapture"])?
            .wait()
    };
    let pinged = container.admit(programs).and_then(|()| {
        let echoes = Echoes::start(&container)?;
        // Twice, as the pipe is there for each program that comes.
        let ended = (run()?, run()?);
        drop(echoes);
        Ok(ended)
    });
    std::env::set_var(NOBODY, "1");
    let alone = run();
    let dismissed = container.dismiss(programs);
    let removed = Container::remove(&name);
    assert_eq!(pinged.unwrap(), (0, 0), "a run inside the container failed");
    assert_eq!(alone.unwrap(), 0, "the run for which nobody sends failed");
    dismissed.unwrap();
    removed.unwrap();
}

/// What the test checks from inside the container.
fn inside() {
    for at in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        let refused = serve(at.is_ipv6()).expect_err(
            "Windows lets a program in a container ping by itself, so nobody has to do it for it",
        );
        assert_eq!(refused.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
        if std::env::var_os(NOBODY).is_some() {
            open(at.is_ipv6()).expect_err("somebody sends though nobody was started");
            continue;
        }
        let asker = asker(open(at.is_ipv6()).unwrap(), at.is_ipv6()).unwrap();
        let (tell, told) = channel();
        for sequence in [7, 8] {
            let request = Request {
                to: SocketAddr::new(at, 0),
                sequence,
                hops: 64,
                tos: 0,
                whole: false,
                options: [0; OPTIONS],
                options_length: 0,
                room: 212_992,
            };
            let tell = tell.clone();
            let answer = Answer::to(move |came| tell.send(came).unwrap());
            asker.send(&request, b"from inside", answer).unwrap();
            let came = told.recv_timeout(SOON).expect("nobody was told");
            let came = came.expect("nothing came back");
            assert_eq!(came.what, What::Reply);
            assert_eq!((came.from.ip(), came.sequence), (at, sequence));
            assert_eq!(came.bytes, b"from inside");
        }
        asker.close();
    }
    if std::env::var_os(NOBODY).is_none() {
        // At once, as when many programs begin to ping: each waits for the next end of the pipe.
        let many: Vec<File> = (0..64)
            .map(|nth| {
                let pipe = open(false).unwrap_or_else(|why| panic!("pipe {nth}: {why}"));
                // SAFETY: just opened, and this test's own.
                unsafe { File::from_raw_handle(pipe as _) }
            })
            .collect();
        drop(many);
    }
}
