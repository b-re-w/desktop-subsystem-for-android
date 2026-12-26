//! What an address holds, read from a small server on this computer.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dsx_api::update::download::Fetch;
use dsx_api::web::{Policy, Web};

/// A server's answer: its status with any fields, and its body.
type Answer = (&'static str, Vec<u8>);

/// Gives each of `answers` to one request, and returns the heads of the requests it got.
fn serve(answers: Vec<Answer>) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let answered = answers.into_iter().map(|(status, body)| {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let length = if status.contains("Content-Length") {
                String::new()
            } else {
                format!("Content-Length: {}\r\n", body.len())
            };
            let head = format!("HTTP/1.1 {status}\r\n{length}Connection: close\r\n\r\n");
            // A reader that has enough goes away.
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            String::from_utf8_lossy(&request).into_owned()
        });
        answered.collect()
    });
    (format!("http://{address}"), server)
}

fn web() -> Web {
    Web::new("DSX/1.2")
}

fn folder(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("web {name} {}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// What a passkey check reads by, over plain HTTP so that the server here can answer it.
fn document(limit: u64) -> Policy {
    Policy {
        https_only: false,
        ..Policy::document(limit)
    }
}

#[test]
fn fr14_an_image_file_is_downloaded_whole() {
    let body: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let (base, server) = serve(vec![("200 OK", body.clone())]);
    let mut out = Vec::new();
    let written = web()
        .fetch(&format!("{base}/16.0.2/system.vhdx?x=1"), &mut out)
        .unwrap();
    assert_eq!(written, body.len() as u64);
    assert!(out == body, "the download arrived changed");
    let request = &server.join().unwrap()[0];
    assert!(request.starts_with("GET /16.0.2/system.vhdx?x=1 HTTP/1.1\r\n"));
    assert!(request.contains("User-Agent: DSX/1.2\r\n"), "{request}");
}

#[test]
fn fr43_a_server_is_told_the_browser_the_caller_names() {
    let (base, server) = serve(vec![("200 OK", b"app".to_vec())]);
    web()
        .fetch_as(&base, Some("Some Browser"), &mut Vec::new())
        .unwrap();
    let request = &server.join().unwrap()[0];
    assert!(
        request.contains("User-Agent: Some Browser\r\n"),
        "{request}"
    );
}

#[test]
fn fr14_a_missing_file_is_an_error_naming_the_status() {
    let (base, server) = serve(vec![("404 Not Found", b"no".to_vec())]);
    let mut out = Vec::new();
    let error = web()
        .fetch(&format!("{base}/nothing"), &mut out)
        .unwrap_err();
    assert!(error.contains("HTTP 404"), "{error}");
    assert!(out.is_empty(), "the page of an error is no download");
    server.join().unwrap();
}

#[test]
fn fr14_a_download_goes_where_the_server_sends_on_to() {
    let (base, server) = serve(vec![
        ("302 Found\r\nLocation: /mirror/file", b"moved".to_vec()),
        ("200 OK", b"from the mirror".to_vec()),
    ]);
    let mut out = Vec::new();
    web().fetch(&format!("{base}/file"), &mut out).unwrap();
    assert_eq!(out, b"from the mirror");
    assert!(server.join().unwrap()[1].starts_with("GET /mirror/file "));
}

#[test]
fn fr14_a_server_that_is_busy_is_asked_again() {
    let (base, server) = serve(vec![
        ("503 Service Unavailable", Vec::new()),
        ("200 OK", b"now".to_vec()),
    ]);
    let mut out = Vec::new();
    web().fetch(&base, &mut out).unwrap();
    assert_eq!(out, b"now");
    server.join().unwrap();
}

#[test]
fn fr15_a_mirror_on_a_drive_is_read_as_a_file() {
    let file = folder("mirror").join("program.json");
    std::fs::write(&file, b"{}").unwrap();
    let path = file.to_str().unwrap();
    for named in [path.to_owned(), format!("file://{path}")] {
        let mut body = Vec::new();
        web().fetch(&named, &mut body).unwrap();
        assert_eq!(body, b"{}");
    }
}

#[test]
fn fr36_a_passkey_check_does_not_follow_a_redirect() {
    let (base, server) = serve(vec![(
        "302 Found\r\nLocation: http://127.0.0.1:1/elsewhere",
        b"moved".to_vec(),
    )]);
    let address = format!("{base}/.well-known/assetlinks.json");
    let error = web()
        .get(&address, &document(1024), &mut Vec::new())
        .unwrap_err();
    assert!(error.contains("redirect"), "{error}");
    server.join().unwrap();
}

#[test]
fn fr36_a_passkey_check_stops_at_its_size_limit() {
    let (base, server) = serve(vec![("200 OK", vec![b'x'; 4096])]);
    let error = web()
        .get(&base, &document(1000), &mut Vec::new())
        .unwrap_err();
    assert!(error.contains("larger than 1000 bytes"), "{error}");
    let _ = server.join();

    let (base, server) = serve(vec![("200 OK", b"[]".to_vec())]);
    let mut body = Vec::new();
    web().get(&base, &document(1000), &mut body).unwrap();
    assert_eq!(body, b"[]");
    server.join().unwrap();
}

#[test]
fn fr36_a_passkey_check_does_not_wait_for_a_silent_site() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let policy = Policy {
        whole: Some(Duration::from_secs(1)),
        ..document(1000)
    };
    assert!(web().get(&base, &policy, &mut Vec::new()).is_err());
}

#[test]
fn fr14_a_download_that_was_cut_off_goes_on_where_it_ended() {
    let to = folder("resume").join("file");
    let _ = std::fs::remove_file(&to);
    let (base, server) = serve(vec![
        // Says ten bytes and sends four.
        ("200 OK\r\nContent-Length: 10", b"0123".to_vec()),
        ("206 Partial Content", b"456789".to_vec()),
    ]);
    let mut told = Vec::new();
    web()
        .resume(&base, &to, 10, &mut |have| told.push(have))
        .unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), b"0123456789");
    assert_eq!(told.last(), Some(&10));
    let requests = server.join().unwrap();
    assert!(!requests[0].contains("Range:"), "{}", requests[0]);
    assert!(
        requests[1].contains("Range: bytes=4-\r\n"),
        "{}",
        requests[1]
    );

    // One that is there is not asked for again: no server answers here any more.
    web().resume(&base, &to, 10, &mut |_| ()).unwrap();
}

#[test]
fn fr14_a_server_that_cannot_go_on_sends_all_of_it_again() {
    let to = folder("again").join("file");
    std::fs::write(&to, b"01").unwrap();
    let (base, server) = serve(vec![("200 OK", b"0123".to_vec())]);
    web().resume(&base, &to, 4, &mut |_| ()).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), b"0123");
    server.join().unwrap();

    // What is longer than the file is the beginning of something else, and a server that sends
    // more than was said is not listened to.
    std::fs::write(&to, b"something else").unwrap();
    let (base, server) = serve(vec![("200 OK", b"012345".to_vec())]);
    let error = web().resume(&base, &to, 4, &mut |_| ()).unwrap_err();
    assert!(error.contains("larger than 4 bytes"), "{error}");
    let _ = server.join();
}
