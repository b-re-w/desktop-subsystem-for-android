//! The process that groups an app's others, as the service starts and ends it.
#![cfg(windows)]

use std::process::{Command, Stdio};

#[test]
fn fr37_the_parent_of_an_apps_processes_ends_with_its_input_and_says_nothing() {
    let mut parent = Command::new(env!("CARGO_BIN_EXE_dsa-app"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = parent.stdin.take();
    assert!(parent.try_wait().unwrap().is_none());
    drop(input);
    let ended = parent.wait_with_output().unwrap();
    assert!(ended.status.success(), "{ended:?}");
    assert!(ended.stdout.is_empty() && ended.stderr.is_empty());
}
