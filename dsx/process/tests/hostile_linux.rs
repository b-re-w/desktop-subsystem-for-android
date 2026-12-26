//! What a guest process that turned against the kernel's process can do to the memory the two share
//! on Linux.
#![cfg(target_os = "linux")]

use dsx_memory::{fixed_file, Pool, PAGE, VIEW};
use dsx_syscall::channel::Channels;
use dsx_syscall::Channel;
use std::os::fd::{AsRawFd, RawFd};

/// Has another process, which holds `file` as a guest process does, cut it to nothing, then to
/// less than a page, and then make it longer than it is. Returns whether it failed at all of it.
fn another_cannot_resize(file: RawFd) -> bool {
    // SAFETY: zeroed is a valid value of the plain structure, which the call fills.
    let len = unsafe {
        let mut about: libc::stat = std::mem::zeroed();
        assert_eq!(libc::fstat(file, &mut about), 0);
        about.st_size as u64
    };
    assert!(len >= PAGE);
    // SAFETY: the child makes plain system calls alone, on a descriptor it has from its parent,
    // and ends without running anything else of the program.
    unsafe {
        let child = libc::fork();
        assert!(child >= 0);
        if child == 0 {
            let done = [0, PAGE - 1, len + PAGE]
                .into_iter()
                .any(|len| libc::ftruncate(file, len as libc::off_t) == 0);
            // Nor may it take the seals' place by mapping less, or by another seal.
            let sealed = libc::fcntl(file, libc::F_ADD_SEALS, libc::F_SEAL_FUTURE_WRITE) == 0;
            libc::_exit(i32::from(done || sealed));
        }
        let mut status = 0;
        assert_eq!(libc::waitpid(child, &mut status, 0), child);
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
    }
}

#[test]
fn nfr5_a_guest_process_cannot_cut_the_pool_short_under_the_kernel() {
    let pool = Pool::create(64 * PAGE).unwrap();
    let last = pool.len() - 1;
    pool.commit(0, pool.len()).unwrap();
    pool.write(last, &[7]).unwrap();
    assert!(another_cannot_resize(pool.handle() as RawFd));
    // SAFETY: the pool's last byte, inside its view.
    assert_eq!(unsafe { pool.address(last).read_volatile() }, 7);
}

#[test]
fn nfr5_a_guest_process_cannot_cut_a_channel_short_under_the_kernel() {
    let channels = Channels::new().unwrap();
    let channel = channels.channel(Channel::SPIN).unwrap();
    assert!(another_cannot_resize(channels.file().as_raw_fd()));
    // A touch of its memory ends this process if there is none.
    channel.close();
    assert!(channel.next().is_none());
}

#[test]
fn nfr5_a_file_the_two_processes_share_keeps_its_length() {
    let file = fixed_file(c"test", 3 * PAGE, false).unwrap();
    assert!(another_cannot_resize(file.as_raw_fd()));
    // SAFETY: a plain query of an open descriptor.
    let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
    let wanted = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
    assert_eq!(seals & wanted, wanted);
}

#[test]
fn nfr5_a_guest_process_cannot_cut_a_lent_piece_short_under_the_kernel() {
    let pool = Pool::create(4 * VIEW).unwrap();
    pool.commit(0, pool.len()).unwrap();
    for write in [true, false] {
        let lent = pool.lend(&[VIEW, 2 * VIEW], write).unwrap();
        let last = 3 * VIEW - 1;
        pool.write(last, &[7]).unwrap();
        assert!(another_cannot_resize(lent.as_raw_fd()));
        // SAFETY: the last lent byte, inside the pool's view.
        assert_eq!(unsafe { pool.address(last).read_volatile() }, 7);
        pool.retire(VIEW, 2 * VIEW).unwrap();
    }
}
