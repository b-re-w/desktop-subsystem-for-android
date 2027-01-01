//! A pool's room for files: the host's own pages of a file at addresses that follow the pool's.
#![cfg(any(windows, target_os = "linux"))]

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

/// The kernel knows a file by a name of its own for as long as some of it is shown.
#[test]
fn x_fr33_a_shown_file_is_known_by_the_kernels_name_until_its_last_piece_goes() {
    let on_disk = Temporary::new("named", 40, 100);
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    let file = FileMemory::of(&on_disk.file, false).unwrap().named(77);
    let other = FileMemory::of(&on_disk.file, false).unwrap();
    assert_eq!(pool.name_of(file.handle()), None, "none of it is shown");
    pool.show_file(LEN, &file, 0, false).unwrap();
    pool.show_file(LEN + VIEW, &file, VIEW, false).unwrap();
    pool.show_file(LEN + 2 * VIEW, &other, 0, false).unwrap();
    assert_eq!(pool.name_of(file.handle()), Some(77));
    assert_eq!(pool.name_of(other.handle()), None, "it was given none");
    pool.hide_file(LEN).unwrap();
    assert_eq!(pool.name_of(file.handle()), Some(77));
    pool.hide_file(LEN + VIEW).unwrap();
    assert_eq!(pool.name_of(file.handle()), None);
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
    // Windows shortens no file while memory of it is shown; Linux does.
    #[cfg(windows)]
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
#[cfg(windows)]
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
#[cfg(windows)]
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

/// Of the bytes from `at` for `len`, as /proc/self/smaps counts them: those in memory, and those
/// of them that are this process's own (anonymous) rather than the host's cache of a file.
#[cfg(target_os = "linux")]
fn held(pool: &Pool, at: u64, len: u64) -> (u64, u64) {
    let start = pool.address(at) as u64;
    let end = start + len;
    let maps = std::fs::read_to_string("/proc/self/smaps").unwrap();
    let (mut inside, mut resident, mut own) = (false, 0, 0);
    for line in maps.lines() {
        let range = line
            .split_once(' ')
            .and_then(|(range, _)| range.split_once('-'));
        if let Some((from, to)) = range {
            if let (Ok(from), Ok(to)) = (u64::from_str_radix(from, 16), u64::from_str_radix(to, 16))
            {
                inside = from < end && to > start;
                continue;
            }
        }
        let kib = |name: &str| {
            (line.strip_prefix(name))
                .and_then(|rest| rest.trim().strip_suffix("kB"))
                .and_then(|kib| kib.trim().parse::<u64>().ok())
        };
        if !inside {
            continue;
        }
        if let Some(rss) = kib("Rss:") {
            resident += rss << 10;
        } else if let Some(anonymous) = kib("Anonymous:") {
            own += anonymous << 10;
        }
    }
    (resident, own)
}

#[test]
#[cfg(target_os = "linux")]
fn fr51_pages_of_a_file_that_are_read_and_written_are_only_the_hosts_cache() {
    let on_disk = Temporary::new("cache", 32, 0);
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    let file = FileMemory::of(&on_disk.file, true).unwrap();
    pool.show_file(LEN, &file, 0, false).unwrap();
    pool.show_file(LEN + VIEW, &file, VIEW, true).unwrap();
    let mut sum = 0u64;
    for page in 0..2 * VIEW / PAGE {
        sum += u64::from(peek(&pool, LEN + page * PAGE));
    }
    assert_eq!(sum, (0..32).sum::<u64>());
    // SAFETY: the page is shown for writing.
    unsafe { pool.address(LEN + VIEW).write_volatile(99) };
    let (resident, own) = held(&pool, LEN, 2 * VIEW);
    assert_eq!(
        resident,
        2 * VIEW,
        "every page that was read is the file's, in memory"
    );
    assert_eq!(own, 0, "no page is a copy of the process's own");

    // A piece that shows nothing any more holds nothing.
    pool.hide_file(LEN).unwrap();
    pool.hide_file(LEN + VIEW).unwrap();
    assert_eq!(held(&pool, LEN, 2 * VIEW), (0, 0));
}

/// What the kernel's process puts in a page that programs share is in the memory of those
/// programs, and the kernel's process holds none of it once it is done with the page.
#[test]
#[cfg(target_os = "linux")]
fn fr51_a_page_the_kernel_filled_for_programs_is_in_their_memory_alone() {
    let pool = Pool::create(LEN).unwrap();
    pool.write(0, &[5; 4 * PAGE as usize]).unwrap();
    // SAFETY: a descriptor of this test's own, which the view owns.
    let program = unsafe { Pool::open(libc::dup(pool.handle() as i32) as usize, LEN) }.unwrap();
    for page in 0..4 {
        assert_eq!(peek(&program, page * PAGE), 5);
    }
    assert_eq!(held(&pool, 0, LEN).0, 4 * PAGE);
    // The pages in the middle, and not the ones beside them.
    pool.rest(PAGE, 2 * PAGE).unwrap();
    assert_eq!(held(&pool, 0, LEN).0, 2 * PAGE);
    assert_eq!(held(&program, 0, LEN).0, 4 * PAGE);
    program.write(PAGE, &[6]).unwrap();
    // What is in them is the same for both, and the kernel has them again when it reads them.
    assert_eq!((peek(&pool, PAGE), peek(&pool, 2 * PAGE)), (6, 5));
    assert!(pool.rest(1, PAGE).is_err());
    assert!(pool.rest(LEN, PAGE).is_err());
}

#[test]
#[cfg(target_os = "linux")]
fn fr51_a_page_of_a_file_that_the_host_cut_short_reads_as_zeros_to_the_kernel() {
    let on_disk = Temporary::new("cut", 16, 0);
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    let file = FileMemory::of(&on_disk.file, true).unwrap();
    pool.show_file(LEN, &file, 0, true).unwrap();
    assert_eq!(peek(&pool, LEN + 5 * PAGE), 5);
    on_disk.file.set_len(2 * PAGE).unwrap();
    // A page still inside the file is never made zeros: the host refuses it only when it cannot
    // read it, which stays a fault.
    assert!(!pool.zero_cut_page(pool.address(LEN + PAGE) as u64));
    assert!(!pool.zero_cut_page(pool.address(LEN + 2 * PAGE) as u64 - 1));
    assert_eq!(peek(&pool, LEN + PAGE), 1);
    // The host faults for the page after the new end; the kernel's fault handler has zeros put
    // there in its place, and the pages before stay the file's.
    assert!(pool.zero_cut_page(pool.address(LEN + 5 * PAGE) as u64 + 7));
    assert_eq!(peek(&pool, LEN + 5 * PAGE), 0);
    // SAFETY: the page is this process's own now.
    unsafe { pool.address(LEN + 5 * PAGE).write_volatile(1) };
    assert_eq!(peek(&pool, LEN + 5 * PAGE), 1);
    assert_eq!(peek(&pool, LEN + PAGE), 1);
    // Places that are not the room are not touched.
    assert!(!pool.zero_cut_page(pool.address(LEN - PAGE) as u64));
    assert!(!pool.zero_cut_page(pool.address(0) as u64 - 1));
    assert!(!pool.zero_cut_page(pool.address(LEN) as u64 + ROOM));
    // Nor is a piece that shows nothing, past any file's end or not.
    assert!(!pool.zero_cut_page(pool.address(LEN + VIEW) as u64));
    pool.hide_file(LEN).unwrap();
    assert!(!pool.zero_cut_page(pool.address(LEN + 6 * PAGE) as u64));
}

/// A page the kernel's process only read is the host's cache alone again, not memory in use, and
/// is there when it is read once more.
#[test]
fn nfr1_a_files_page_that_was_read_is_let_go_of_and_stays_shown() {
    let on_disk = Temporary::new("rest", 40, 0);
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    let file = FileMemory::of(&on_disk.file, false).unwrap();
    pool.show_file(LEN, &file, 0, false).unwrap();
    pool.show_file(LEN + VIEW, &file, VIEW, false).unwrap();
    for page in 0..32 {
        assert_eq!(peek(&pool, LEN + page * PAGE), page as u8);
    }
    // Across the two pieces, and all but the first and the last page.
    pool.rest_file(LEN + PAGE, 30 * PAGE).unwrap();
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let held = (0..32).filter(|page| {
            // SAFETY: the structure is plain data, and zero is a valid value of it.
            let mut one: PSAPI_WORKING_SET_EX_INFORMATION = unsafe { std::mem::zeroed() };
            one.VirtualAddress = pool.address(LEN + page * PAGE).cast();
            // SAFETY: the buffer is `one`, of the size given, and the process is this one.
            let read = unsafe {
                QueryWorkingSetEx(
                    GetCurrentProcess(),
                    (&raw mut one).cast(),
                    std::mem::size_of_val(&one) as u32,
                )
            };
            assert_ne!(read, 0);
            // SAFETY: the call filled the attributes; bit 0 says the page is in the working set.
            let flags = unsafe { one.VirtualAttributes.Flags };
            flags & 1 != 0
        });
        assert_eq!(held.collect::<Vec<_>>(), [0, 31]);
        let told: Vec<_> = (pool.held_files().iter())
            .map(|one| (one.file == file.handle(), one.at, one.pages))
            .collect();
        assert_eq!(told, [(true, 0, 1), (true, VIEW, 0x8000)]);
    }
    for page in 0..32 {
        assert_eq!(peek(&pool, LEN + page * PAGE), page as u8);
    }
    // A place that shows nothing is none to let go of, and the pool's own memory is no file.
    pool.rest_file(LEN + 4 * VIEW, PAGE).unwrap();
    assert!(pool.rest_file(0, PAGE).is_err());
    assert!(pool.rest_file(LEN + ROOM, PAGE).is_err());
}

/// What the kernel read a few bytes of here and there goes as the guest rests, and what it may write stays.
#[cfg(windows)]
#[test]
fn nfr1_every_page_of_a_file_that_was_only_read_is_let_go_of_at_rest() {
    let on_disk = Temporary::new("rest-shown", 40, 0);
    let pool = Pool::with_room(LEN, ROOM).unwrap();
    let read = FileMemory::of(&on_disk.file, false).unwrap();
    let written = FileMemory::of(&on_disk.file, true).unwrap();
    pool.show_file(LEN, &read, 0, false).unwrap();
    pool.show_file(LEN + 5 * VIEW, &read, VIEW, false).unwrap();
    pool.show_file(LEN + 2 * VIEW, &written, 0, true).unwrap();
    // One that is shown and that nobody read.
    pool.show_file(LEN + 7 * VIEW, &read, 0, false).unwrap();
    let pages = [0, 3 * PAGE, 5 * VIEW, 2 * VIEW + PAGE];
    let look = || pages.map(|at| peek(&pool, LEN + at));
    assert_eq!(look(), [0, 3, 16, 1]);
    let held = || {
        (pool.held_files().iter())
            .map(|one| one.file)
            .collect::<Vec<_>>()
    };
    assert_eq!(held().len(), 3);
    // The host may have brought pages beside those that were read.
    let went = pool.rest_shown();
    assert!(went >= 3 * PAGE && went % PAGE == 0, "{went}");
    assert_eq!(held(), [written.handle()]);
    assert_eq!(pool.rest_shown(), 0);
    assert_eq!(look(), [0, 3, 16, 1]);
}
