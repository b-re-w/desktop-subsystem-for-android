//! The number of the descriptor a Linux guest process's address space keeps. The test closes the
//! numbers that would be the guest's, which are the whole process's, so it is alone in this file.
#![cfg(target_os = "linux")]

use dsx_memory::{AddressSpace, Change, Pool, PoolFile, Room, PAGE};
use std::sync::Arc;

const POOL: u64 = 64 * PAGE;

/// Where the process's own descriptors begin in this test.
const OWN_FROM: libc::c_int = 512;

/// A process that goes on with another program closes every descriptor its guest may have been
/// given. The address space lets go of its pages after that as before, as often as programs
/// follow each other.
#[test]
fn fr49_pages_go_after_the_guests_descriptors_are_closed() {
    // The test reads no input: the lowest number is free, as in a guest process that starts.
    // SAFETY: a plain value.
    unsafe { libc::close(0) };
    let pool = Pool::create(POOL).unwrap();
    // SAFETY: a plain call; the copy is the process's own descriptor of the pool's file.
    let copy = unsafe {
        libc::fcntl(
            pool.handle() as libc::c_int,
            libc::F_DUPFD_CLOEXEC,
            OWN_FROM,
        )
    };
    assert!(copy >= OWN_FROM);
    // SAFETY: the descriptor was made above and nothing else uses it.
    let file = Arc::new(unsafe { PoolFile::open(copy as usize, POOL) });
    // SAFETY: a new mapping anywhere the host chooses; nothing of this process is touched.
    let room = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            Room::len_for(POOL) as usize,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        )
    };
    assert_ne!(room, libc::MAP_FAILED);
    // SAFETY: the room was set aside above for this alone.
    let mut space = unsafe { AddressSpace::new(file, Room::new(room as u64, POOL)) }.unwrap();

    // The descriptor of the kernel's side goes with the others here, and is not closed again.
    std::mem::forget(pool);
    // The test's output stays.
    for from_to in [(0u32, 0u32), (3, OWN_FROM as u32 - 1)] {
        // SAFETY: plain values; nothing of the test uses these numbers any more.
        let closed = unsafe { libc::syscall(libc::SYS_close_range, from_to.0, from_to.1, 0u32) };
        assert_eq!(closed, 0);
    }

    let at = 9 * PAGE;
    for program in 1..=2 {
        // A page that is mapped nowhere is on its place on the shelf.
        let home = Change::Home {
            guest: 0,
            pages: 1,
            at,
            own: at,
        };
        let gone = Change::Drop {
            pages: 1,
            at,
            own: at,
        };
        if let Err(error) = space.apply([home, gone]) {
            panic!("a page of program {program} did not go: {error}");
        }
        if let Err(error) = space.clear() {
            panic!("what program {program} had did not go: {error}");
        }
    }
}
