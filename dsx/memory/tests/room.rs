//! A pool's room for files: the host's own pages of a file at addresses that follow the pool's.
#![cfg(windows)]

use dsx_memory::{FileMemory, Pool, PAGE, VIEW};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};

const LEN: u64 = 4 * VIEW;
const ROOM: u64 = 8 * VIEW;

/// A file of `pages` pages and `more` bytes, each page filled with its number, that is gone
/// when the test ends.
struct Temporary {
    path: std::path::PathBuf,
    file: File,
}

impl Temporary {
    fn new(name: &str, pages: u8, more: usize) -> Self {
        let path = std::env::temp_dir().join(format!("dsx-room-{name}-{}", std::process::id()));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        for page in 0..pages {
            file.write_all(&[page; PAGE as usize]).unwrap();
        }
        file.write_all(&vec![pages; more]).unwrap();
        Self { path, file }
    }

    fn byte(&mut self, at: u64) -> u8 {
        let mut byte = [0];
        self.file.seek(SeekFrom::Start(at)).unwrap();
        self.file.read_exact(&mut byte).unwrap();
        byte[0]
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The byte at `at`, which is in the pool or where a file is shown.
fn peek(pool: &Pool, at: u64) -> u8 {
    // SAFETY: the tests read only committed pages and what they have shown.
    unsafe { pool.address(at).read_volatile() }
}

#[test]
fn fr51_a_files_pages_follow_the_pools_and_are_the_hosts_own() {
    let mut on_disk = Temporary::new("own", 40, 100);
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    pool.commit(0, LEN).unwrap();
    pool.write(LEN - 1, &[7]).unwrap();
    let file = FileMemory::of(&on_disk.file, true).unwrap();

    // Two pieces of the file side by side, the later one first.
    assert_eq!(pool.show_file(LEN, &file, VIEW, true).unwrap(), VIEW);
    assert_eq!(pool.show_file(LEN + VIEW, &file, 0, true).unwrap(), VIEW);
    assert_eq!(peek(&pool, LEN - 1), 7, "the pool's last byte is its own");
    assert_eq!(peek(&pool, LEN), 16);
    assert_eq!(peek(&pool, LEN + VIEW + 3 * PAGE), 3);
    let shown = |at| {
        pool.file_at(at)
            .map(|(found, from)| (found == file.handle(), from))
    };
    assert_eq!(shown(LEN + 5), Some((true, VIEW + 5)));
    assert_eq!(shown(LEN + VIEW + 3 * PAGE), Some((true, 3 * PAGE)));
    assert_eq!(shown(LEN + 2 * VIEW), None);
    assert_eq!(shown(0), None, "the pool's own pages are no file's");

    // SAFETY: the page is shown for writing.
    unsafe { pool.address(LEN + 5).write_volatile(200) };
    assert_eq!(on_disk.byte(VIEW + 5), 200);
    on_disk.file.seek(SeekFrom::Start(VIEW + 6)).unwrap();
    on_disk.file.write_all(&[201]).unwrap();
    assert_eq!(peek(&pool, LEN + 6), 201);
}

#[test]
fn fr51_the_last_piece_of_a_file_is_as_long_as_the_file_and_its_place_is_used_again() {
    let mut on_disk = Temporary::new("last", 34, 100);
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    let file = FileMemory::of(&on_disk.file, true).unwrap();
    let place = LEN + 3 * VIEW;
    for _ in 0..3 {
        // 34 pages and a little: the third piece has three pages.
        assert_eq!(
            pool.show_file(place, &file, 2 * VIEW, false).unwrap(),
            3 * PAGE
        );
        assert_eq!(peek(&pool, place + 2 * PAGE + 99), 34);
        assert_eq!(peek(&pool, place + 2 * PAGE + 100), 0, "after the end");
        assert_eq!(pool.show_file(place, &file, 0, false).unwrap(), VIEW);
        assert_eq!(peek(&pool, place + 15 * PAGE), 15);
    }
    // The whole room can be shown at once, and the places around a short one are not touched.
    for piece in 0..ROOM / VIEW {
        pool.show_file(LEN + piece * VIEW, &file, (piece % 3) * VIEW, false)
            .unwrap();
    }
    assert_eq!(peek(&pool, LEN + 2 * VIEW), 32);
    assert_eq!(peek(&pool, LEN + 3 * VIEW), 0);

    // With nothing shown, nothing of the file is held.
    drop(file);
    assert!(on_disk.file.set_len(PAGE).is_err());
    for piece in 0..ROOM / VIEW {
        pool.hide_file(LEN + piece * VIEW).unwrap();
    }
    pool.hide_file(LEN).unwrap();
    assert_eq!(pool.file_at(LEN), None);
    on_disk.file.set_len(PAGE).unwrap();
    assert_eq!(on_disk.byte(0), 0);
}

/// Where the host's record of the addresses at `at` begins, and how many bytes it is of.
fn record(pool: &Pool, at: u64) -> (u64, u64) {
    use windows_sys::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION};
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut about: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&about);
    // SAFETY: the call writes `about`, of the size given.
    let written = unsafe { VirtualQuery(pool.address(at).cast(), &mut about, size) };
    assert_eq!(written, size);
    let start = about.AllocationBase as u64 - pool.address(0) as u64;
    (start, about.RegionSize as u64)
}

#[test]
fn nfr1_places_that_show_nothing_any_more_cost_the_host_one_record() {
    let on_disk = Temporary::new("record", 34, 100);
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    let file = FileMemory::of(&on_disk.file, false).unwrap();
    let show = |piece: u64| {
        // Every third piece is the file's last, which is short.
        let from = piece % 3 * VIEW;
        pool.show_file(LEN + piece * VIEW, &file, from, false)
            .unwrap();
    };
    let hide = |piece: u64| pool.hide_file(LEN + piece * VIEW).unwrap();
    (0..ROOM / VIEW).for_each(show);
    [5, 3, 4].into_iter().for_each(hide);
    assert_eq!(record(&pool, LEN + 3 * VIEW), (LEN + 3 * VIEW, 3 * VIEW));
    // The pieces around are shown still, and one in the middle can be again.
    assert_eq!(peek(&pool, LEN + 2 * VIEW), 32);
    assert_eq!(peek(&pool, LEN + 6 * VIEW), 0);
    show(4);
    assert_eq!(peek(&pool, LEN + 4 * VIEW), 16);
    [4, 0, 7, 1, 6, 2].into_iter().for_each(hide);
    assert_eq!(record(&pool, LEN), (LEN, ROOM));
}

#[test]
fn fr51_a_pool_with_room_for_files_is_the_same_pool() {
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    assert_eq!((pool.len(), pool.room()), (LEN, ROOM));
    pool.commit(0, 2 * PAGE).unwrap();
    pool.write(PAGE, &[1, 2]).unwrap();
    #[cfg(target_arch = "x86_64")]
    {
        // mov eax, 42; ret
        pool.write(0, &[0xB8, 42, 0, 0, 0, 0xC3]).unwrap();
        pool.allow_code(0, PAGE).unwrap();
        // SAFETY: the bytes are a function that takes nothing and returns a number in eax.
        let code: extern "sysv64" fn() -> u32 = unsafe { std::mem::transmute(pool.address(0)) };
        assert_eq!(code(), 42);
    }
    pool.discard(PAGE, PAGE).unwrap();
    assert_eq!(peek(&pool, PAGE), 0);
    // The room is not part of the pool's memory.
    assert!(pool.commit(LEN, PAGE).is_err());
    assert!(pool.write(LEN, &[1]).is_err());
}

#[test]
fn fr51_a_file_is_shown_only_in_pieces_of_the_room_and_of_the_file() {
    let on_disk = Temporary::new("refused", 2, 0);
    let file = FileMemory::of(&on_disk.file, false).unwrap();
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    assert!(pool.show_file(0, &file, 0, false).is_err());
    assert!(pool.show_file(LEN + PAGE, &file, 0, false).is_err());
    assert!(pool.show_file(LEN + ROOM, &file, 0, false).is_err());
    assert!(pool.show_file(LEN, &file, VIEW, false).is_err());
    // A file open for reading alone is not shown for writing, and the place stays usable.
    assert!(pool.show_file(LEN, &file, 0, true).is_err());
    assert_eq!(pool.show_file(LEN, &file, 0, false).unwrap(), 2 * PAGE);
    assert!(pool.hide_file(LEN - VIEW).is_err());
    assert!(Pool::with_room(LEN + PAGE, ROOM).is_err());
    assert!(Pool::create(LEN)
        .unwrap()
        .show_file(LEN, &file, 0, false)
        .is_err());
}
