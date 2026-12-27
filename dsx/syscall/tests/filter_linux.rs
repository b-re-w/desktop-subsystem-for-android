//! What the host's kernel does with the calls of a thread that has a guest thread's filter, on the
//! processor the test runs on: a call the guest's kernel did not let pass ends in a signal, and
//! nothing of it is done.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use dsx_syscall::pass::{filter, install_now, marked, Instruction, List, Processor};
use std::ffi::CString;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// The first descriptor that a call may name here, one of the process's own below it, and one of the
/// guest's.
const NAMED_FROM: u32 = 200;
const OWN: u64 = 100;
const GUESTS: u64 = 512;

/// The filter every guest thread begins with.
fn guest_filter() -> Vec<Instruction> {
    let processor = Processor::this().expect("the processor the test runs on");
    filter(&List::first(), processor, NAMED_FROM).unwrap()
}

/// How a process ended that took the filter and then made `call` and nothing else. `file` is at
/// [`GUESTS`] and at [`OWN`] there.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// It ended itself after the call, which returned this.
    Returned(i32),
    /// By the signal of a call that the filter sends to the guest's kernel.
    Refused,
    Otherwise(i32),
}

fn makes(file: &File, (number, arguments): (i64, [u64; 6])) -> Ended {
    let program = guest_filter();
    let leaves = marked(false, [0; 6]);
    // SAFETY: the child makes plain system calls alone, on what it has from its parent, and ends
    // without running anything else of the program.
    let status = unsafe {
        let child = libc::fork();
        assert!(child >= 0);
        if child == 0 {
            let of_the_guest = libc::dup2(file.as_raw_fd(), GUESTS as i32);
            let own = libc::dup2(file.as_raw_fd(), OWN as i32);
            if of_the_guest < 0 || own < 0 {
                libc::_exit(100);
            }
            // The test's program may have a handler of its own for it.
            libc::signal(libc::SIGSYS, libc::SIG_DFL);
            if install_now(&program, false).is_err() {
                libc::_exit(101);
            }
            let [a, b, c, d, e, f] = arguments;
            let returned = libc::syscall(number as libc::c_long, a, b, c, d, e, f);
            let [_, b, c, d, e, f] = leaves;
            loop {
                libc::syscall(libc::SYS_exit_group, returned as u64 & 0x3f, b, c, d, e, f);
            }
        }
        let mut status = 0;
        assert_eq!(libc::waitpid(child, &mut status, 0), child);
        status
    };
    if libc::WIFEXITED(status) {
        Ended::Returned(libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGSYS {
        Ended::Refused
    } else {
        Ended::Otherwise(status)
    }
}

fn place(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("filter-linux");
    std::fs::create_dir_all(&folder).unwrap();
    let place = folder.join(name);
    let _ = std::fs::remove_file(&place);
    let _ = std::fs::remove_dir(&place);
    place
}

#[test]
fn fr52_the_host_does_not_carry_out_a_call_outside_the_filter() {
    let file = File::create(place("beside")).unwrap();
    let folder = place("folder");
    let name = CString::new(folder.as_os_str().as_bytes()).unwrap();
    let here = libc::AT_FDCWD as u64;
    let arguments = [here, name.as_ptr() as u64, 0o700, 0, 0, 0];
    // Also not where the thread says that its guest's kernel let the call pass.
    for arguments in [arguments, marked(false, arguments), marked(true, arguments)] {
        let ended = makes(&file, (libc::SYS_mkdirat, arguments));
        assert_eq!(ended, Ended::Refused);
        assert!(!folder.exists(), "the host made the folder");
    }
}

#[test]
fn fr52_the_host_does_not_carry_out_a_call_on_a_descriptor_of_the_processs_own() {
    let file = File::create(place("written")).unwrap();
    let written = b"w";
    let write = |descriptor| {
        let arguments = [descriptor, written.as_ptr() as u64, 1, 0, 0, 0];
        (libc::SYS_pwrite64, arguments)
    };
    let len = || file.metadata().unwrap().len();
    let (number, own) = write(OWN);
    for arguments in [own, marked(true, own), marked(false, own)] {
        assert_eq!(makes(&file, (number, arguments)), Ended::Refused);
        assert_eq!(len(), 0, "the host wrote to the process's own file");
    }
    // One of the guest's: nothing is done before the guest's kernel let the call pass, and the
    // same call is carried out after.
    let (number, theirs) = write(GUESTS);
    assert_eq!(makes(&file, (number, theirs)), Ended::Refused);
    assert_eq!(len(), 0);
    let passed = marked(true, theirs);
    assert_eq!(makes(&file, (number, passed)), Ended::Returned(1));
    assert_eq!(len(), 1);
}
