//! A connection that leaves the computer, over a socket of the host's.
#![cfg(all(windows, target_arch = "x86_64"))]

use dsx_kernel::links::{Links, Setting, BROKEN, BYTES, ENDED, MADE, SPACE};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;
use windows_sys::Win32::Networking::WinSock::{
    WSASocketW, AF_INET, INVALID_SOCKET, IPPROTO_TCP, SOCK_STREAM, WSA_FLAG_NO_HANDLE_INHERIT,
    WSA_FLAG_OVERLAPPED,
};

const SOON: Duration = Duration::from_secs(10);

struct Guest {
    links: Links,
    raised: Receiver<()>,
}

/// A socket as a guest process makes one.
fn socket() -> usize {
    // SAFETY: the call takes values only.
    let socket = unsafe {
        WSASocketW(
            AF_INET.into(),
            SOCK_STREAM,
            IPPROTO_TCP,
            std::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    assert_ne!(socket, INVALID_SOCKET);
    socket
}

impl Guest {
    fn new() -> Self {
        // It has this process ready for sockets.
        drop(TcpListener::bind("127.0.0.1:0").unwrap());
        let (raise, raised) = channel();
        let raise = std::sync::Mutex::new(raise);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        });
        Self { links, raised }
    }

    fn wait(&self, link: u64, states: u64) -> u64 {
        loop {
            let state = self.links.state(link);
            if state & states != 0 {
                return state;
            }
            self.raised.recv_timeout(SOON).expect("nobody was told");
            while self.links.news(&mut [0; 4]) > 0 {}
        }
    }

    fn connected(&self) -> (u64, TcpStream) {
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let link = (self.links)
            .connect(socket(), None, other.local_addr().unwrap())
            .unwrap();
        assert_eq!(self.wait(link, MADE | ENDED) & MADE, MADE);
        let (stream, from) = other.accept().unwrap();
        stream.set_read_timeout(Some(SOON)).unwrap();
        assert_eq!(self.links.here(link), Some(from));
        (link, stream)
    }

    fn send(&self, link: u64, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            assert_eq!(self.wait(link, SPACE | BROKEN) & BROKEN, 0);
            let (to, room) = self.links.space(link);
            let count = room.min(bytes.len());
            // SAFETY: the room is this side's until it says `sent`.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, count) };
            self.links.sent(link, count);
            bytes = &bytes[count..];
        }
    }

    fn receive(&self, link: u64, length: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        while bytes.len() < length && self.wait(link, BYTES | ENDED) & BYTES != 0 {
            let (from, count) = self.links.waiting(link);
            // SAFETY: the bytes stay until this side says `taken`.
            bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(from, count) });
            self.links.taken(link, count);
        }
        bytes
    }
}

#[test]
fn fr28_what_is_sent_over_a_socket_of_the_hosts_arrives_and_is_answered() {
    let guest = Guest::new();
    let (link, mut other) = guest.connected();
    guest.links.set(link, Setting::NoDelay(true));
    guest.links.set(link, Setting::KeepAlive(60));
    let much: Vec<u8> = (0..1 << 20).map(|at: u32| (at % 251) as u8).collect();
    let answer = std::thread::spawn(move || {
        let mut bytes = vec![0; 1 << 20];
        other.read_exact(&mut bytes).unwrap();
        other.write_all(&bytes).unwrap();
        bytes
    });
    guest.send(link, &much);
    assert!(guest.receive(link, much.len()) == much);
    assert!(answer.join().unwrap() == much);
    // The other side ended it well: that is no error.
    assert_eq!(guest.receive(link, 1), []);
    assert_eq!(guest.links.error(link), 0);
    guest.links.close(link);
}

#[test]
fn fr28_either_side_may_end_first_and_still_take_what_comes() {
    let guest = Guest::new();
    let (link, mut other) = guest.connected();
    guest.send(link, b"the last");
    guest.links.finish(link);
    let mut bytes = Vec::new();
    other.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"the last");
    other.write_all(b"an answer").unwrap();
    assert_eq!(guest.receive(link, 9), b"an answer");
    guest.links.close(link);

    let (link, mut other) = guest.connected();
    other.shutdown(Shutdown::Write).unwrap();
    assert_eq!(guest.wait(link, ENDED) & BROKEN, 0);
    guest.send(link, b"still here");
    guest.links.close(link);
    let mut bytes = Vec::new();
    other.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"still here");
}

#[test]
fn fr28_a_connection_nobody_takes_or_that_is_torn_says_so() {
    const ECONNREFUSED: i32 = 111;
    const ECONNRESET: i32 = 104;
    let guest = Guest::new();
    let nobody = {
        let place = TcpListener::bind("127.0.0.1:0").unwrap();
        place.local_addr().unwrap()
    };
    let link = guest.links.connect(socket(), None, nobody).unwrap();
    assert_eq!(guest.wait(link, MADE | ENDED) & MADE, 0);
    assert_eq!(guest.links.error(link), ECONNREFUSED);
    assert_eq!(guest.links.error(link), 0);
    guest.links.close(link);

    // Unread bytes have the host reset the connection when it is closed.
    let (link, other) = guest.connected();
    guest.send(link, b"nobody reads this");
    other.peek(&mut [0; 1]).unwrap();
    drop(other);
    guest.wait(link, BROKEN);
    assert_eq!(guest.links.error(link), ECONNRESET);
    guest.links.close(link);
}

#[test]
fn fr28_a_connection_given_up_before_it_is_made_goes() {
    let guest = Guest::new();
    // An address for documents, which nobody has.
    let to: SocketAddr = "192.0.2.1:9".parse().unwrap();
    if let Ok(link) = guest.links.connect(socket(), None, to) {
        assert_eq!(guest.links.state(link) & MADE, 0);
        guest.links.close(link);
        assert_eq!(guest.links.state(link), ENDED | BROKEN);
    }
}
