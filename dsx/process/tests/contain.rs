//! A guest's processes inside the host's container: they make compartments and run code
//! there, and the host refuses them the user's files.
//!
//! This needs the computer's hypervisor. Where it is off, the test says so and passes without
//! running.
#![cfg(windows)]

use dsx_memory::{Access, Change, Pool, PAGE};
use dsx_process::contain::Container;
use dsx_process::kernel::Guest;
use dsx_syscall::x86_64::{FRAME_RFLAGS, FRAME_RIP};
use dsx_syscall::{Compartment, Frame, Reply, Request};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

const HOST: &str = env!("CARGO_BIN_EXE_dsx-process-host");
const TEST: &str = "fr52_a_guest_process_in_the_container_runs_code_and_is_refused_the_users_files";
/// Set for the run of this test that is inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_THE_CONTAINER";
const CODE_AT: u64 = 0x40_0000;
const GETPID: u64 = 39;

#[test]
fn fr52_a_guest_process_in_the_container_runs_code_and_is_refused_the_users_files() {
    if std::env::var_os(INSIDE).is_some() {
        return inside();
    }
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return;
    }
    let name = format!("dsx.test.contain.{}", std::process::id());
    // The test program and the guest process's program are both below this folder.
    let programs = Path::new(HOST).parent().unwrap();
    let container = Container::open(&name).unwrap();
    let admitted = container.admit(programs);
    // The only test of this program, so nothing else reads the environment meanwhile.
    std::env::set_var(INSIDE, "1");
    let ended = admitted.and_then(|()| {
        container
            .start(&std::env::current_exe().unwrap(), &["--exact", TEST])?
            .wait()
    });
    let dismissed = container.dismiss(programs);
    let removed = Container::remove(&name);
    assert_eq!(ended.unwrap(), 0, "the run inside the container failed");
    dismissed.unwrap();
    removed.unwrap();
}

/// What the test checks from inside the container.
fn inside() {
    let home = std::env::var_os("USERPROFILE").expect("the user's folder is named");
    let refused = std::fs::read_dir(&home).map(|_| ()).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
    assert!(
        Compartment::available(),
        "the hypervisor cannot be reached from inside the container"
    );

    // mov eax, 39; syscall
    let code = [0xB8, 0x27, 0x00, 0x00, 0x00, 0x0F, 0x05];
    let text = 2 * PAGE;
    let pool = Arc::new(Pool::create(16 * PAGE).unwrap());
    pool.commit(0, 3 * PAGE).unwrap();
    pool.write(text, &code).unwrap();
    let guest = Guest::start(Path::new(HOST), &pool, 0, 2).unwrap();
    let channel = guest.channel.clone();
    assert!(matches!(channel.next(), Some(Request::Start { .. })));
    assert!(guest.changes.push(Change::Map {
        guest: CODE_AT,
        pages: 1,
        at: text,
        access: Access::READ_EXECUTE,
    }));
    let mut frame: Frame = [0; dsx_syscall::channel::FRAME];
    frame[FRAME_RIP] = CODE_AT;
    frame[FRAME_RFLAGS] = 0x2;
    channel.reply(Reply::SetFrame(Box::new(frame)));
    match channel.next() {
        Some(Request::Syscall(call)) => assert_eq!(call.number, GETPID),
        other => panic!("the code's system call was expected, not {other:?}"),
    }
}
