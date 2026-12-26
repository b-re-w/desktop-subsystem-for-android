//! The memory for a guest process's own pages on macOS, which the kernel's process makes, maps and
//! hands to the process: what a hostile process does to what it was handed does not take the pages
//! from the kernel's mapping, and the host counts them as the guest process's.
#![cfg(target_os = "macos")]

use dsx_memory::{OwnPages, Peer, Pool, PAGE, VIEW};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

const LEN: &str = "DSX_HOSTILE_LEN";
const USED: u64 = 8 << 20;

extern "C" {
    fn mach_memory_entry_purgable_control(entry: u32, control: i32, state: *mut i32) -> i32;
}

/// What the host counts as this process's memory.
fn footprint() -> u64 {
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut read: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is `read`, of the kind asked for, and the process is this one.
    let failed = unsafe {
        libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, (&raw mut read).cast())
    };
    assert_eq!(failed, 0);
    read.ri_phys_footprint
}

/// The guest process, when the test below starts this program again.
#[test]
fn other_process() {
    let Some(len) = std::env::var_os(LEN) else {
        return;
    };
    let len: u64 = len.to_str().unwrap().parse().unwrap();
    let (_pieces, own) = dsx_memory::peer::meet().unwrap();
    let _pages = OwnPages::of(own, len).unwrap();
    let say = |what: String| println!("## {what}");
    say(footprint().to_string());
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    say(footprint().to_string());
    // The ways there are to have the host take pages from an entry that others map: to make it
    // purgeable and empty, once as volatile and once at once.
    let refused = [1, 2].iter().all(|&state| {
        let mut state = state;
        // SAFETY: a port of this process's and a word of this frame's.
        unsafe { mach_memory_entry_purgable_control(own, 0, &mut state) != 0 }
    });
    say(refused.to_string());
    let _ = std::io::stdin().read(&mut [0]);
}

#[test]
fn nfr5_a_guest_process_cannot_take_its_own_pages_from_the_kernels_mapping() {
    let pool = Pool::create(256 * VIEW).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "other_process", "--nocapture"])
        .env(LEN, pool.len().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    pool.commit(0, VIEW).unwrap();
    let (peer, _) = Peer::meet(child.id(), &pool, 0).unwrap();
    let mut asks = child.stdin.take().unwrap();
    let mut says = BufReader::new(child.stdout.take().unwrap());
    let mut hear = || loop {
        let mut line = String::new();
        assert_ne!(says.read_line(&mut line).unwrap(), 0, "it ended");
        if let Some((_, said)) = line.split_once("## ") {
            return said.trim().to_string();
        }
    };
    let before: u64 = hear().parse().unwrap();
    let ours = footprint();
    let page = [0x5a; PAGE as usize];
    for at in (0..USED).step_by(PAGE as usize) {
        peer.write(at, &page).unwrap();
    }
    let ours = footprint().saturating_sub(ours);
    writeln!(asks).unwrap();
    let theirs = hear().parse::<u64>().unwrap().saturating_sub(before);
    assert!(theirs >= USED, "{theirs} bytes count as the process's");
    assert!(ours < USED / 2, "{ours} bytes count as the kernel's");
    assert_eq!(hear(), "true", "the entry can be emptied");
    let whole = |peer: &Peer| {
        let mut read = [0; PAGE as usize];
        (0..USED).step_by(PAGE as usize).all(|at| {
            peer.read(at, &mut read).unwrap();
            read == page
        })
    };
    assert!(whole(&peer));
    // Nor does it take them with it when it ends.
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(whole(&peer));
    assert!(peer.read(pool.len(), &mut [0]).is_err());
}
