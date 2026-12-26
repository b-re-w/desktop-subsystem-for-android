//! The `dsa-channeld` executable, as init runs it.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::Command;

use dsa_protocol::auth::{bootconfig_entry, BootSecret};

fn bootconfig(name: &str, text: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn pr6_the_daemon_stops_when_the_boot_has_no_secret() {
    let path = bootconfig("no-secret", "androidboot.hardware = \"cutf_cvm\"\n");
    let output = Command::new(env!("CARGO_BIN_EXE_dsa-channeld"))
        .arg("--bootconfig")
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("dsa.control.secret"), "{stderr}");
}

#[test]
fn pr6_the_daemon_never_prints_the_secret() {
    let secret = BootSecret::from_bytes([0x3c; 32]);
    let path = bootconfig("secret", &bootconfig_entry(&secret));
    // This kernel has no device for the host, so the daemon keeps retrying; stop it once it said that it
    // tries, or ended.
    let mut child = Command::new(env!("CARGO_BIN_EXE_dsa-channeld"))
        .arg("--bootconfig")
        .arg(&path)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(child.stderr.take().unwrap());
    let mut stderr = String::new();
    while !stderr.contains("connecting to the host") {
        let read = said.read_line(&mut stderr).unwrap();
        assert_ne!(read, 0, "it ended and said only: {stderr}");
    }
    child.kill().unwrap();
    said.read_to_string(&mut stderr).unwrap();
    child.wait().unwrap();
    assert!(!stderr.contains(&secret.to_hex()), "{stderr}");
}

#[test]
fn pr6_each_message_reaches_the_kernel_log_as_one_record() {
    // The kernel log makes a record of every write. A datagram socket does the same, so
    // a line written in pieces shows up here as pieces.
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixDatagram;
    use std::time::Duration;

    let path = bootconfig("records", "androidboot.hardware = \"cutf_cvm\"\n");
    let (reader, writer) = UnixDatagram::pair().unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_dsa-channeld"))
        .arg("--bootconfig")
        .arg(&path)
        .stderr(OwnedFd::from(writer))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    reader
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut buffer = [0u8; 4096];
    let size = reader.recv(&mut buffer).expect("a message");
    let record = String::from_utf8_lossy(&buffer[..size]);
    assert!(record.starts_with("dsa-channeld: "), "{record:?}");
    assert!(record.ends_with('\n'), "{record:?}");
    assert!(record.contains("dsa.control.secret"), "{record:?}");
}
