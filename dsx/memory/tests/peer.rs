//! What the kernel's process takes of another process's handles, by the numbers that one says.
#![cfg(windows)]

use dsx_memory::peer::Right;
use dsx_memory::Peer;
use std::fs::File;
use std::io::ErrorKind;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::process::{Child, Command, Stdio};

/// A process that waits until its input ends.
fn other() -> Child {
    (Command::new("cmd").args(["/d", "/c", "pause"]))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn nfr5_a_number_that_is_no_handle_of_the_other_process_is_refused() {
    let mut child = other();
    let peer = Peer::of(&child).unwrap();
    for at in [0, -1, -2, -3, -4, -5, -6, isize::MIN] {
        for number in [at as usize, at as u32 as usize] {
            let said = peer.fetch(number).unwrap_err();
            assert_eq!(said.kind(), ErrorKind::InvalidInput, "{number:#x}");
            let said = peer.take_over(number).unwrap_err();
            assert_eq!(said.kind(), ErrorKind::InvalidInput, "{number:#x}");
            peer.take(number);
        }
    }
    assert!(child.try_wait().unwrap().is_none(), "it goes on");
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn x_fr7_a_handle_that_is_taken_over_is_gone_from_the_other_process() {
    let mut child = other();
    let peer = Peer::of(&child).unwrap();
    let file = (File::options().read(true).write(true))
        .open("NUL")
        .unwrap();
    let theirs = (peer.give(file.as_raw_handle() as usize, Right::Talk)).unwrap();
    let own = |handle: usize| {
        // SAFETY: made just now, and nobody else has it.
        drop(unsafe { File::from_raw_handle(handle as _) });
    };
    own(peer.fetch(theirs).unwrap());
    // It was only copied, so it is there still.
    own(peer.take_over(theirs).unwrap());
    assert!(peer.fetch(theirs).is_err(), "the other process has it");
    child.kill().unwrap();
    child.wait().unwrap();
}
