//! A page that something in the host still holds after it was given back is no page of the pool's
//! any more.
#![cfg(target_os = "linux")]

use dsx_memory::{Pool, PAGE, VIEW};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;

/// What a kernel's memory begins at a multiple of.
const BLOCK: u64 = 32 << 20;

/// A folder of the test's own in the host's file system in memory, gone with it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = PathBuf::from(format!("/dev/shm/dsx-test-{name}-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        Self(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The host's kernel holds the page at `at` of the pool, by its address in this process and not
/// through the pool's file, until the pipe is read: what a driver does that uses a program's
/// memory.
fn hold(pool: &Pool, at: u64) -> File {
    let mut ends = [0; 2];
    // SAFETY: the call writes the two descriptors, which are this test's own from here on.
    let (read, write) = unsafe {
        assert_eq!(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC), 0);
        (File::from_raw_fd(ends[0]), File::from_raw_fd(ends[1]))
    };
    let page = libc::iovec {
        iov_base: pool.address(at).cast(),
        iov_len: PAGE as usize,
    };
    // SAFETY: the page is the pool's, which outlives the pipe.
    let held = unsafe { libc::vmsplice(write.as_raw_fd(), &page, 1, 0) };
    assert_eq!(held, PAGE as isize);
    read
}

fn after_a_discard(pool: &Pool) {
    let mut held = Vec::new();
    for page in 0..4 {
        pool.write(page * PAGE, &[0xa0 + page as u8; PAGE as usize])
            .unwrap();
        held.push(hold(pool, page * PAGE));
    }
    // Two pages side by side go at once, and their neighbours stay.
    pool.discard(PAGE, 2 * PAGE).unwrap();
    let mut found = [0u8; PAGE as usize];
    for (page, want) in [(0, 0xa0), (1, 0), (2, 0), (3, 0xa3)] {
        pool.read(page * PAGE, &mut found).unwrap();
        assert_eq!(found, [want; PAGE as usize], "page {page}");
    }
    // The next program's bytes do not reach what is still held.
    pool.write(PAGE, &[0x55; 2 * PAGE as usize]).unwrap();
    for (page, mut pipe) in held.into_iter().enumerate() {
        pipe.read_exact(&mut found).unwrap();
        assert_eq!(found, [0xa0 + page as u8; PAGE as usize], "held {page}");
    }
}

#[test]
fn lfr8_a_page_held_by_the_host_is_not_the_next_ones_after_a_discard() {
    let folder = Folder::new("orphan");
    let pool = Pool::for_kernel_in(4 * VIEW, 0, BLOCK, &folder.0).unwrap();
    // Every host but one set for testing its kernel.
    if !pool.pages_alone() {
        eprintln!("the host puts all shared memory in large pages");
        return;
    }
    after_a_discard(&pool);
}

#[test]
fn lfr8_a_pool_in_a_folder_is_a_new_file_and_whole_pieces() {
    let folder = Folder::new("folder");
    assert!(Pool::for_kernel_in(VIEW + PAGE, 0, BLOCK, &folder.0).is_err());
    let pool = Pool::for_kernel_in(VIEW, 2 * VIEW, BLOCK, &folder.0).unwrap();
    assert_eq!(pool.address(0) as u64 % BLOCK, 0);
    assert_eq!((pool.len(), pool.room()), (VIEW, 2 * VIEW));
    let Err(why) = Pool::for_kernel_in(VIEW, 0, BLOCK, &folder.0) else {
        panic!("another program's file was taken for the pool");
    };
    assert_eq!(why.kind(), ErrorKind::AlreadyExists);
    assert!(!Pool::create(VIEW).unwrap().pages_alone());
}
