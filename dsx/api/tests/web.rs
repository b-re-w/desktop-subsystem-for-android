//! What an address holds, read from a small server on this computer.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dsx_api::update::download::Fetch;
use dsx_api::web::{Policy, Remote, Web};
use dsx_files::bytes::Bytes;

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

/// Answers every request of each connection with the parts of `file` it asks for, and hangs up in the middle
/// of the answers whose numbers are in `cut`. One that does not take `several` gives the whole file then. Returns how many connections there were, and the parts asked for.
fn serve_parts(
    file: Vec<u8>,
    cut: &'static [usize],
    connections: usize,
    several: bool,
) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let mut asked = Vec::new();
        for _ in 0..connections {
            let (mut stream, _) = listener.accept().unwrap();
            loop {
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    request.push(byte[0]);
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let Some(range) = request.split("Range: bytes=").nth(1) else {
                    break;
                };
                let range = range.lines().next().unwrap().to_owned();
                let part = |range: &str| {
                    let (first, last) = range.split_once('-').unwrap();
                    let (first, last): (usize, usize) =
                        (first.parse().unwrap(), last.parse().unwrap());
                    let about = format!("Content-Range: bytes {range}/{}\r\n", file.len());
                    (about, &file[first..=last])
                };
                let (about, body) = if !range.contains(',') {
                    let (about, body) = part(&range);
                    (format!("206 Partial Content\r\n{about}"), body.to_vec())
                } else if several {
                    let mut body = Vec::new();
                    for one in range.split(',') {
                        let (about, bytes) = part(one);
                        body.extend(format!("\r\n--b0\r\n{about}\r\n").as_bytes());
                        body.extend(bytes);
                    }
                    body.extend(b"\r\n--b0--\r\n");
                    let kind = "Content-Type: multipart/byteranges; boundary=b0";
                    (format!("206 Partial Content\r\n{kind}\r\n"), body)
                } else {
                    asked.push(range);
                    // Who hears that it is the whole file goes away.
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", file.len());
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&file);
                    break;
                };
                asked.push(range);
                let head = format!("HTTP/1.1 {about}Content-Length: {}\r\n\r\n", body.len());
                stream.write_all(head.as_bytes()).unwrap();
                if cut.contains(&asked.len()) {
                    stream.write_all(&body[..body.len() / 2]).unwrap();
                    break;
                }
                stream.write_all(&body).unwrap();
            }
        }
        asked
    });
    (format!("http://{address}/system"), server)
}

#[test]
fn x_fr36_parts_come_over_one_connection_and_each_as_it_comes() {
    let file: Vec<u8> = (0..300_000u32).map(|at| (at / 7 % 251) as u8).collect();
    let (url, server) = serve_parts(file.clone(), &[], 1, true);
    let remote = Remote::new(web(), &url, file.len() as u64);
    // The first two are one stretch of the file.
    let wanted = [0..1000, 1000..70_000, 200_000..200_001, 90_000..100_000];
    let mut got = Vec::new();
    remote
        .read_each(&wanted, &mut |index, bytes| {
            assert_eq!(index, got.len());
            got.push(bytes);
            Ok(())
        })
        .unwrap();
    for (part, bytes) in wanted.iter().zip(&got) {
        assert!(*bytes == file[part.start as usize..part.end as usize]);
    }
    // Nobody asks for what is not there.
    let past = remote.take(file.len() as u64 - 1, 2).unwrap_err();
    assert_eq!(past.kind(), std::io::ErrorKind::UnexpectedEof);
    let asked = server.join().unwrap();
    assert_eq!(asked, ["0-69999,200000-200000,90000-99999"]);

    // A server that does not take several is asked for each.
    let (url, server) = serve_parts(file.clone(), &[], 2, false);
    let remote = Remote::new(web(), &url, file.len() as u64);
    let mut count = 0;
    remote
        .read_each(&wanted, &mut |index, bytes| {
            assert!(bytes == got[index]);
            count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(count, wanted.len());
    let asked = server.join().unwrap();
    assert_eq!(asked[1..], ["0-69999", "200000-200000", "90000-99999"]);
}

#[test]
fn x_fr36_parts_go_on_where_the_connection_ended() {
    let file: Vec<u8> = (0..50_000u32).map(|at| (at / 3 % 249) as u8).collect();
    let (url, server) = serve_parts(file.clone(), &[1], 2, true);
    let remote = Remote::new(web(), &url, file.len() as u64);
    let wanted = [0..10_000, 20_000..30_000, 40_000..50_000];
    let mut count = 0;
    remote
        .read_each(&wanted, &mut |index, bytes| {
            assert_eq!(index, count, "none comes twice");
            count += 1;
            let part = &wanted[index];
            assert!(bytes == file[part.start as usize..part.end as usize]);
            Ok(())
        })
        .unwrap();
    assert_eq!(count, 3);
    let asked = server.join().unwrap();
    assert_eq!(
        asked,
        ["0-9999,20000-29999,40000-49999", "20000-29999,40000-49999"]
    );

    // One that never comes is an error, and not asked for without an end.
    let (url, server) = serve_parts(file.clone(), &[1], 1, true);
    let remote = Remote::new(web(), &url, file.len() as u64);
    assert!(remote.take(0, 10_000).is_err());
    server.join().unwrap();
}

#[test]
fn x_fr37_a_server_that_cannot_be_reached_is_told_from_one_that_refuses() {
    // Nobody listens there any more.
    let gone = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", gone.local_addr().unwrap());
    drop(gone);
    let why = Remote::new(web(), &url, 100).take(0, 5).unwrap_err();
    assert_eq!(why.kind(), std::io::ErrorKind::NetworkUnreachable, "{why}");
    let (url, server) = serve(vec![("404 Not Found", b"no".to_vec())]);
    let why = Remote::new(web(), &url, 100).take(0, 5).unwrap_err();
    assert_ne!(why.kind(), std::io::ErrorKind::NetworkUnreachable, "{why}");
    server.join().unwrap();
}

#[test]
fn x_fr36_a_server_that_gives_no_parts_is_told_apart() {
    let (url, server) = serve(vec![("200 OK", vec![7; 100])]);
    let why = Remote::new(web(), &url, 100).take(10, 5).unwrap_err();
    assert!(why.to_string().contains("no parts"), "{why}");
    let _ = server.join();
}
