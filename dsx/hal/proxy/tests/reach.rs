//! Programs that speak to a proxy, to destinations that the host knows different ways to.

use dsx_proxy::{end_of_head, reach, Way};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::thread::{self, JoinHandle};

/// Somebody who answers one connection.
fn somebody(answer: impl FnOnce(&mut TcpStream) + Send + 'static) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let thread = thread::spawn(move || answer(&mut listener.accept().unwrap().0));
    (address, thread)
}

fn head_of(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    while end_of_head(&head).is_none() {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

fn rest_of(mut stream: TcpStream) -> String {
    let mut rest = String::new();
    stream.read_to_string(&mut rest).unwrap();
    rest
}

fn http(at: SocketAddr) -> Way {
    Way::Http(at.ip().to_string(), at.port())
}

#[test]
fn fr28_a_tunnel_goes_through_the_proxy_the_host_has_for_it() {
    let (proxy, answered) = somebody(|stream| {
        let head = head_of(stream);
        assert!(
            head.starts_with("CONNECT far.test:443 HTTP/1.1\r\n"),
            "{head}"
        );
        assert!(head.contains("User-Agent: an app\r\n"), "{head}");
        // What the destination says at once is not lost.
        stream
            .write_all(b"HTTP/1.1 200 Fine\r\nVia: me\r\n\r\nhello")
            .unwrap();
        let mut said = [0; 4];
        stream.read_exact(&mut said).unwrap();
        assert_eq!(&said, b"word");
    });
    let head = b"CONNECT far.test:443 HTTP/1.1\r\nHost: far.test:443\r\nUser-Agent: an app\r\n\r\n";
    let reached = reach(head, |url| {
        assert_eq!(url, "https://far.test:443/");
        vec![http(proxy)]
    });
    assert_eq!(reached.told, b"HTTP/1.1 200 Fine\r\nVia: me\r\n\r\n");
    let mut stream = reached.stream.unwrap();
    stream.write_all(b"word").unwrap();
    assert_eq!(rest_of(stream), "hello");
    answered.join().unwrap();
}

#[test]
fn fr28_a_proxy_that_refuses_says_so_to_the_program() {
    let (proxy, answered) = somebody(|stream| {
        head_of(stream);
        stream
            .write_all(b"HTTP/1.1 403 No\r\nContent-Length: 3\r\n\r\nwhy")
            .unwrap();
    });
    let reached = reach(b"CONNECT far.test:443 HTTP/1.1\r\n\r\n", |_| {
        vec![http(proxy)]
    });
    assert!(reached.told.starts_with(b"HTTP/1.1 403 No\r\n"));
    assert_eq!(rest_of(reached.stream.unwrap()), "why");
    answered.join().unwrap();
}

#[test]
fn fr28_a_request_through_the_proxy_is_the_only_one_of_its_connection() {
    let (proxy, answered) = somebody(|stream| {
        let head = head_of(stream);
        assert!(
            head.starts_with("POST http://far.test/a?b HTTP/1.1\r\n"),
            "{head}"
        );
        assert!(head.contains("Proxy-Authorization: me\r\n"), "{head}");
        assert!(head.ends_with("Connection: close\r\n\r\n"), "{head}");
        assert!(!head.contains("keep-alive"), "{head}");
        stream.write_all(b"HTTP/1.1 204 Done\r\n\r\n").unwrap();
    });
    let head = b"POST http://far.test/a?b HTTP/1.1\r\nHost: far.test\r\n\
        Proxy-Connection: keep-alive\r\nProxy-Authorization: me\r\nContent-Length: 0\r\n\r\n";
    let reached = reach(head, |url| {
        assert_eq!(url, "http://far.test:80/a?b");
        vec![http(proxy)]
    });
    assert!(reached.told.is_empty());
    assert_eq!(
        rest_of(reached.stream.unwrap()),
        "HTTP/1.1 204 Done\r\n\r\n"
    );
    answered.join().unwrap();
}

#[test]
fn fr28_a_proxy_that_is_gone_is_passed_over_for_the_next() {
    let gone = {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.local_addr().unwrap()
    };
    let (proxy, answered) = somebody(|stream| {
        head_of(stream);
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
    });
    let reached = reach(b"CONNECT far.test:443 HTTP/1.1\r\n\r\n", |_| {
        vec![http(gone), http(proxy)]
    });
    assert!(reached.stream.is_some());
    answered.join().unwrap();
}

#[test]
fn fr28_a_socks_proxy_is_given_the_destinations_name() {
    let (proxy, answered) = somebody(|stream| {
        let mut asked = [0; 3];
        stream.read_exact(&mut asked).unwrap();
        assert_eq!(asked, [5, 1, 0]);
        stream.write_all(&[5, 0]).unwrap();
        let mut asked = [0; 15];
        stream.read_exact(&mut asked).unwrap();
        assert_eq!(&asked, b"\x05\x01\x00\x03\x08far.test\x00\x50");
        stream.write_all(&[5, 0, 0, 1, 10, 0, 0, 1, 0, 80]).unwrap();
        // The destination itself: it is asked for a path, and no word is for a proxy.
        let head = head_of(stream);
        assert!(
            head.starts_with("GET /a HTTP/1.1\r\nHost: far.test\r\n"),
            "{head}"
        );
        assert!(!head.contains("Proxy"), "{head}");
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nit").unwrap();
    });
    let head =
        b"GET http://far.test/a HTTP/1.1\r\nHost: far.test\r\nProxy-Authorization: me\r\n\r\n";
    let way = Way::Socks(proxy.ip().to_string(), proxy.port());
    let reached = reach(head, |_| vec![way]);
    assert!(reached.told.is_empty());
    assert_eq!(
        rest_of(reached.stream.unwrap()),
        "HTTP/1.1 200 OK\r\n\r\nit"
    );
    answered.join().unwrap();
}

#[test]
fn fr28_this_computer_is_not_reached_by_way_of_the_proxy() {
    let (here, _) = somebody(|_| {});
    for host in [
        "localhost",
        "127.0.0.1",
        "[::1]",
        "0.0.0.0",
        "[::ffff:127.0.0.1]",
    ] {
        let head = format!("CONNECT {host}:{} HTTP/1.1\r\n\r\n", here.port());
        let reached = reach(head.as_bytes(), |_| vec![Way::Direct]);
        assert!(reached.stream.is_none(), "{host}");
        assert!(reached.told.starts_with(b"HTTP/1.1 403 "), "{host}");
    }
}

#[test]
fn fr28_what_is_no_request_to_a_proxy_is_told_so() {
    for head in [
        "GET / HTTP/1.1\r\n\r\n",
        "CONNECT far.test HTTP/1.1\r\n\r\n",
        "CONNECT :443 HTTP/1.1\r\n\r\n",
        "GET https://far.test/ HTTP/1.1\r\n\r\n",
        "GET http://far.test/ HTTP/1.1\r\nno field\r\n\r\n",
        "\u{16}\u{3}\u{1}\r\n\r\n",
    ] {
        let reached = reach(head.as_bytes(), |_| panic!("{head:?} has no way"));
        assert!(reached.stream.is_none());
        assert!(reached.told.starts_with(b"HTTP/1.1 400 "), "{head:?}");
    }
}
