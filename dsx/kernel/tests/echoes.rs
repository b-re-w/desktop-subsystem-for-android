//! Echo requests of ICMP that leave the guest through the host, as `ping` sends them.
#![cfg(windows)]

use dsx_kernel::echoes::{asker, serve, Answer, Asker, Request, What, AGAIN, OPTIONS};
use dsx_kernel::links::{Links, MADE, SPACE};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    DuplicateHandle, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, HANDLE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const SOON: Duration = Duration::from_secs(10);

fn links() -> (Links, Receiver<()>) {
    let (raise, raised) = channel();
    let raise = std::sync::Mutex::new(raise);
    let links = Links::new(&[], move || {
        let _ = raise.lock().unwrap().send(());
    });
    (links, raised)
}

/// The host's side of echo requests, with the end of the pipe that a guest process makes for
/// them, taken from that process as the kernel's process takes it.
fn windows(ipv6: bool) -> Result<Box<dyn Asker>, i32> {
    asker(taken(serve(ipv6).unwrap()), ipv6)
}

/// A handle of this process's own as another process takes it: a duplicate of the host's.
fn taken(handle: usize) -> usize {
    let mut made: HANDLE = std::ptr::null_mut();
    // SAFETY: the handle is open and this test's, which closes it once it has the duplicate.
    let done = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle as HANDLE,
            GetCurrentProcess(),
            &mut made,
            0,
            0,
            DUPLICATE_SAME_ACCESS | DUPLICATE_CLOSE_SOURCE,
        )
    };
    assert_ne!(
        done, 0,
        "the handle is no object that another process can take"
    );
    made as usize
}

/// A request to this computer with nothing more than its socket's room, as the kernel's
/// default send buffer has it.
fn plain() -> Request {
    Request {
        to: (Ipv4Addr::LOCALHOST, 0).into(),
        sequence: 0,
        hops: 64,
        tos: 0,
        whole: false,
        options: [0; OPTIONS],
        options_length: 0,
        room: 212_992,
    }
}

#[test]
fn fr28_an_echo_request_through_the_host_comes_back_answered() {
    let (links, raised) = links();
    for at in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        let link = links.echoes(windows(at.is_ipv6()).unwrap());
        assert_eq!(links.state(link), MADE | SPACE);
        // Asking in vain has the host tell of what comes next.
        assert_eq!(links.echoed(link), Err(AGAIN));
        let request = Request {
            to: SocketAddr::new(at, 0),
            sequence: 7,
            hops: 64,
            tos: 0,
            whole: false,
            ..plain()
        };
        links
            .echo(link, &request, b"from the guest", &mut || {
                windows(at.is_ipv6())
            })
            .unwrap();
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
    let link = links.echoes(windows(false).unwrap());
    links.close(link);
    let request = Request {
        to: (Ipv4Addr::LOCALHOST, 0).into(),
        sequence: 1,
        hops: 64,
        tos: 0,
        whole: false,
        ..plain()
    };
    assert!(links
        .echo(link, &request, b"late", &mut || windows(false))
        .is_err());
    assert!(links.echoed(link).is_err());
}

#[test]
fn fr28_a_request_with_options_of_ipv4_is_answered() {
    let (links, raised) = links();
    let link = links.echoes(windows(false).unwrap());
    assert_eq!(links.echoed(link), Err(AGAIN));
    let request = Request {
        sequence: 3,
        options: route(),
        options_length: OPTIONS,
        ..plain()
    };
    links
        .echo(link, &request, b"where", &mut || windows(false))
        .unwrap();
    raised.recv_timeout(SOON).expect("nobody was told");
    // On CI's Windows runner the answer to 127.0.0.1 came back without options; whether
    // Windows records a route on the same computer was not found out. Only the answer is sure.
    let came = links.echoed(link).unwrap();
    assert_eq!(came.what, What::Reply);
    assert_eq!(came.bytes, b"where");
    links.close(link);
}

/// Record the route (as `ping -R` asks), with room for nine addresses.
fn route() -> [u8; OPTIONS] {
    let mut options = [0; OPTIONS];
    options[..3].copy_from_slice(&[7, 39, 4]);
    options
}

/// A host side that keeps the requests it is given, and answers none.
struct Keeping(Arc<Mutex<Vec<Request>>>);

impl Asker for Keeping {
    fn room(&self, length: usize) -> usize {
        100 + length
    }

    fn send(&self, request: &Request, _: &[u8], _: Answer) -> Result<(), i32> {
        self.0.lock().unwrap().push(*request);
        Ok(())
    }

    fn close(&self) {}
}

#[test]
fn fr28_the_options_of_ipv4_go_to_the_host_with_their_request() {
    let (links, _raised) = links();
    let given = Arc::new(Mutex::new(Vec::new()));
    let link = links.echoes(Box::new(Keeping(given.clone())));
    let request = Request {
        options: route(),
        options_length: OPTIONS,
        ..plain()
    };
    let open = &mut || -> Result<Box<dyn Asker>, i32> { Ok(Box::new(Keeping(given.clone()))) };
    links.echo(link, &request, b"where", open).unwrap();
    let given = given.lock().unwrap();
    assert_eq!(given.len(), 1);
    assert_eq!(&given[0].options[..given[0].options_length], &route()[..]);
    links.close(link);
}

/// A host side that never answers, as a computer that is not there: it keeps each request's
/// answer until it is closed, which ends them, as closing a handle of Windows' does.
struct Silent {
    kept: Arc<Kept>,
    /// Which one of those opened it is.
    number: usize,
}

#[derive(Default)]
struct Kept {
    opened: AtomicUsize,
    closed: AtomicUsize,
    waiting: Mutex<Vec<(usize, Answer)>>,
}

impl Asker for Silent {
    fn room(&self, length: usize) -> usize {
        100 + length
    }

    fn send(&self, _: &Request, _: &[u8], answer: Answer) -> Result<(), i32> {
        self.kept
            .waiting
            .lock()
            .unwrap()
            .push((self.number, answer));
        Ok(())
    }

    fn close(&self) {
        self.kept.closed.fetch_add(1, Ordering::Relaxed);
        // Dropped unanswered: nothing came, and their room is given back.
        let mine = |(number, _): &(usize, Answer)| *number == self.number;
        self.kept.waiting.lock().unwrap().retain(|it| !mine(it));
    }
}

#[test]
fn fr28_a_ping_to_a_computer_that_never_answers_goes_on_and_keeps_no_more_than_its_room() {
    let (links, _raised) = links();
    let kept = Arc::new(Kept::default());
    let open = |kept: &Arc<Kept>| -> Result<Box<dyn Asker>, i32> {
        let number = kept.opened.fetch_add(1, Ordering::Relaxed);
        Ok(Box::new(Silent {
            kept: kept.clone(),
            number,
        }))
    };
    let link = links.echoes(open(&kept).unwrap());
    let room = 1000;
    let request = Request { room, ..plain() };
    // Many more than the room holds, as `ping` sends one a second for as long as it runs.
    for sequence in 0..200 {
        let request = Request {
            sequence,
            ..request
        };
        links
            .echo(link, &request, b"anybody", &mut || open(&kept))
            .expect("a send failed for the requests that wait");
        let waiting = kept.waiting.lock().unwrap().len();
        // Each keeps 107 bytes: what waits stays within the room, and one more.
        assert!(
            waiting * 107 <= room + 107,
            "{waiting} wait after {sequence}"
        );
    }
    assert!(kept.closed.load(Ordering::Relaxed) > 0);
    assert!(kept.opened.load(Ordering::Relaxed) > 2);
    assert_eq!(links.echoed(link), Err(AGAIN));
    // Closing the socket ends what still waits.
    links.close(link);
    assert!(kept.waiting.lock().unwrap().is_empty());
}

#[test]
fn fr28_the_pipe_a_guest_process_makes_for_echo_requests_is_one_the_kernels_process_takes() {
    // Windows' own handle for echo requests is memory of the process that opened it, which no
    // other process can take: the kernel's process refused every ping of a guest's program.
    for ipv6 in [false, true] {
        let handed = taken(serve(ipv6).unwrap());
        let (links, raised) = links();
        let link = links.echoes(asker(handed, ipv6).unwrap());
        assert_eq!(links.echoed(link), Err(AGAIN));
        let to = match ipv6 {
            true => IpAddr::V6(Ipv6Addr::LOCALHOST),
            false => IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let request = Request {
            to: SocketAddr::new(to, 0),
            sequence: 11,
            ..plain()
        };
        links
            .echo(link, &request, b"handed over", &mut || windows(ipv6))
            .unwrap();
        raised.recv_timeout(SOON).expect("nobody was told");
        let came = links.echoed(link).unwrap();
        assert_eq!((came.what, came.sequence), (What::Reply, 11));
        assert_eq!(came.bytes, b"handed over");
        links.close(link);
    }
}

/// A host side whose process ended: it takes nothing more.
struct Ended(Arc<AtomicUsize>);

impl Asker for Ended {
    fn room(&self, length: usize) -> usize {
        100 + length
    }

    fn send(&self, _: &Request, _: &[u8], _: Answer) -> Result<(), i32> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Err(9)
    }

    fn close(&self) {}

    fn ended(&self) -> bool {
        true
    }
}

#[test]
fn fr28_a_ping_socket_whose_sending_process_ended_goes_on_with_the_process_that_sends_now() {
    let (links, _raised) = links();
    let refused = Arc::new(AtomicUsize::new(0));
    let link = links.echoes(Box::new(Ended(refused.clone())));
    let given = Arc::new(Mutex::new(Vec::new()));
    let open = &mut || -> Result<Box<dyn Asker>, i32> { Ok(Box::new(Keeping(given.clone()))) };
    links.echo(link, &plain(), b"still here", open).unwrap();
    assert_eq!(refused.load(Ordering::Relaxed), 0);
    assert_eq!(given.lock().unwrap().len(), 1);
    links.close(link);
}

#[test]
fn fr28_a_request_the_host_refuses_at_once_fails_its_send_with_the_reason() {
    // More bytes than an echo request carries: Windows takes no such request, and `sendto` says
    // so (EMSGSIZE), as a ping socket of the kernel's own does.
    let (links, _raised) = links();
    let link = links.echoes(windows(false).unwrap());
    let request = Request {
        sequence: 2,
        ..plain()
    };
    let refused = links.echo(link, &request, &vec![0; 70_000], &mut || windows(false));
    assert_eq!(refused, Err(90));
    // The socket goes on: the next request is sent and answered.
    links
        .echo(link, &request, b"after", &mut || windows(false))
        .unwrap();
    links.close(link);
}
