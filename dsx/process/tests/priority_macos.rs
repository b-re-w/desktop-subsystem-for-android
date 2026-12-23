//! The kernel's process runs in a container and gives the guest processes it started their
//! priorities from there, so the sandbox of macOS must let a program do that for its children.
#![cfg(target_os = "macos")]

use dsx_process::contain::Container;
use std::fs::File;
use std::io::{Error, Read};
use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};

const TEST: &str = "fr44_a_program_in_the_macos_sandbox_puts_its_child_behind_the_others";
/// Set for the run inside the container, and for the child that one starts.
const ROLE: &str = "DSX_TEST_ROLE";

#[test]
fn fr44_a_program_in_the_macos_sandbox_puts_its_child_behind_the_others() {
    match std::env::var(ROLE).as_deref() {
        Ok("inside") => return inside(),
        Ok(_) => {
            // The child runs until its input ends.
            std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
            return;
        }
        Err(_) => {}
    }
    let own = std::env::current_exe().unwrap();
    let container = Container::open("dsx-test-priority").unwrap();
    container.admit(own.parent().unwrap()).unwrap();
    // The only test of this program, so nothing else reads the environment meanwhile.
    std::env::set_var(ROLE, "inside");
    let (mut output, written) = std::io::pipe().unwrap();
    let written = File::from(OwnedFd::from(written));
    let input = File::open("/dev/null").unwrap();
    let run = container
        .start_into(&own, &["--exact", TEST, "--nocapture"], &input, &written)
        .unwrap();
    drop(written);
    // Read to the end, for why it failed if it did.
    let mut said = String::new();
    output.read_to_string(&mut said).unwrap();
    assert_eq!(run.wait().unwrap(), 0, "the run inside failed: {said}");
}

fn inside() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST])
        .env(ROLE, "child")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let given = [libc::PRIO_DARWIN_BG, 0].map(|background| {
        // SAFETY: a plain call for a child that runs until its input ends.
        match unsafe { libc::setpriority(libc::PRIO_DARWIN_PROCESS, child.id(), background) } {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    });
    drop(child.stdin.take());
    child.wait().unwrap();
    assert!(given.iter().all(Result::is_ok), "{given:?}");
}
