//! What a program in the macOS sandbox may open while it runs, as its container is let into a
//! folder and out of it. The program is this test's own run again, and the only test of its file:
//! it starts itself with an environment of its own.
#![cfg(target_os = "macos")]

use dsx_process::contain::Container;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const TEST: &str = "fr29_a_running_program_is_let_into_a_folder_and_out_of_it";
/// The shared folder, set for the run of this test that is inside the container.
const FOLDER: &str = "DSX_TEST_FOLDER";
/// What the run inside writes before what it found.
const FOUND: &str = "dsx-test-found";
/// How long the host may take to hand a word over.
const SOON: Duration = Duration::from_secs(20);

#[test]
fn fr29_a_running_program_is_let_into_a_folder_and_out_of_it() {
    if let Some(folder) = std::env::var_os(FOLDER) {
        return inside(folder.into());
    }
    let folder = std::env::temp_dir().join(format!("dsx-shared-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("theirs"), "the user's").unwrap();

    let own = std::env::current_exe().unwrap();
    let container = Container::open("dsx-test-folders").unwrap();
    container.admit(own.parent().unwrap()).unwrap();
    std::env::set_var(FOLDER, &folder);
    let (input, asks) = std::io::pipe().unwrap();
    let (output, written) = std::io::pipe().unwrap();
    let [input, written] = [OwnedFd::from(input), OwnedFd::from(written)].map(File::from);
    let mut asks = File::from(OwnedFd::from(asks));
    let run = container
        .start_into(&own, &["--exact", TEST, "--nocapture"], &input, &written)
        .unwrap();
    drop((input, written));
    let mut lines = BufReader::new(output).lines().map(Result::unwrap);
    let mut said = Vec::new();
    let mut opens = |asks: &mut File| {
        asks.write_all(b"?\n").unwrap();
        for line in lines.by_ref() {
            if let Some((_, found)) = line.split_once(FOUND) {
                return found.trim() == "open";
            }
            said.push(line);
        }
        panic!("the run inside ended: {said:#?}");
    };
    // The word goes over a pipe of its own, so it may come after the question does.
    let mut becomes = |open: bool| {
        let until = Instant::now() + SOON;
        while Instant::now() < until {
            if opens(&mut asks) == open {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    };
    assert!(becomes(false), "a folder nobody shares is shut");
    container.admit_writing(&folder).unwrap();
    assert!(becomes(true), "a folder that is shared is open");
    container.dismiss(&folder).unwrap();
    assert!(becomes(false), "one that is no longer shared is shut again");
    // What it was started with it keeps, and the host says so.
    assert!(container.dismiss(own.parent().unwrap()).is_err());
    drop(asks);
    assert_eq!(run.wait().unwrap(), 0);
    let theirs = std::fs::read_to_string(folder.join("theirs")).unwrap();
    assert_eq!(theirs, "from inside", "it wrote there while it was let in");
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Says for each line it reads whether it can read and write the user's file.
fn inside(folder: PathBuf) {
    dsx_process::contain::follow_starter().unwrap();
    let file = folder.join("theirs");
    for _ in std::io::stdin().lines() {
        let open = std::fs::read(&file).is_ok() && std::fs::write(&file, "from inside").is_ok();
        println!("{FOUND} {}", if open { "open" } else { "shut" });
    }
}
