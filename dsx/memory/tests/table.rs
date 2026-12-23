//! What the host holds for a table of the kernel's process.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_memory::table::Table;

/// Whether the host holds memory for the page of the table at `at`, asked without touching it.
#[cfg(windows)]
fn held(at: *mut u8) -> bool {
    use windows_sys::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT};
    // SAFETY: plain numbers, which the call fills.
    let mut page: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the call reads what the system has at an address of this process, into `page`.
    let read = unsafe { VirtualQuery(at.cast(), &mut page, size_of_val(&page)) };
    assert_ne!(read, 0);
    // Windows sets memory aside for a committed page whether it was touched or not.
    page.State == MEM_COMMIT
}

/// The page tables of this process say it. The host's one page of zeros does not count: every entry
/// that shows it shows the same page, which the host has in any case, so no memory is behind it, and
/// /proc/self/smaps does not count it either. On kernels 7.0 the first 2048 pages of a new table
/// show it before anything here touched them. mincore() is not asked, as it says yes for it.
#[cfg(target_os = "linux")]
fn held(at: *mut u8) -> bool {
    match scan(at, Table::part(), true) {
        Ok(found) => !found.is_empty(),
        // Before 6.7: a word for each page, in memory (bit 63) or put away (bit 62).
        Err(_) => {
            use std::os::unix::fs::FileExt;
            let mut entry = [0; 8];
            let place = (at as usize / Table::part() * entry.len()) as u64;
            tables().read_exact_at(&mut entry, place).unwrap();
            u64::from_ne_bytes(entry) & (0b11 << 62) != 0
        }
    }
}

/// The page tables of this process, as a file.
#[cfg(target_os = "linux")]
fn tables() -> &'static std::fs::File {
    static TABLES: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| std::fs::File::open("/proc/self/pagemap").unwrap())
}

#[cfg(target_os = "linux")]
const PRESENT: u64 = 1 << 3;
#[cfg(target_os = "linux")]
const SWAPPED: u64 = 1 << 4;
#[cfg(target_os = "linux")]
const ZEROS: u64 = 1 << 5;
#[cfg(target_os = "linux")]
const GUARD: u64 = 1 << 8;

/// The pages of the `len` bytes at `at` that the page tables have an entry for, as ranges of
/// addresses with what each is, at most 64; with `memory`, only those with memory behind them. One
/// walk of the kernel's, which brings nothing.
#[cfg(target_os = "linux")]
fn scan(at: *mut u8, len: usize, memory: bool) -> std::io::Result<Vec<[u64; 3]>> {
    use std::os::fd::AsRawFd;
    /// `PAGEMAP_SCAN`, which Linux has since 6.7.
    const SCAN: u64 = 0xC060_6610;
    let mut found = vec![[0u64; 3]; 64];
    let from = at as u64;
    let (unwanted, wanted) = if memory {
        (ZEROS, PRESENT | SWAPPED)
    } else {
        (0, PRESENT | SWAPPED | GUARD)
    };
    // Its size, no flags, the range, where the walk ended, the room for answers, no limit of
    // pages, what is asked for as absent, what is required with that turned round, any of these,
    // and what to say of each.
    let mut ask: [u64; 12] = [
        96,
        0,
        from,
        from + len as u64,
        0,
        found.as_mut_ptr() as u64,
        found.len() as u64,
        0,
        unwanted,
        unwanted,
        wanted,
        KINDS.iter().fold(0, |all, (bit, _)| all | bit),
    ];
    // SAFETY: the structure and the room it names live through the call, which writes only there.
    let count = unsafe { libc::ioctl(tables().as_raw_fd(), SCAN as _, ask.as_mut_ptr()) };
    if count < 0 {
        return Err(std::io::Error::last_os_error());
    }
    found.truncate(count as usize);
    Ok(found)
}

#[cfg(target_os = "linux")]
const KINDS: [(u64, &str); 6] = [
    (1 << 2, "file"),
    (PRESENT, "present"),
    (SWAPPED, "swapped"),
    (ZEROS, "the page of zeros"),
    (1 << 6, "huge"),
    (GUARD, "guard"),
];

#[cfg(target_os = "macos")]
fn held(at: *mut u8) -> bool {
    let mut page = 0;
    // SAFETY: one page of a mapping of this process, and one byte for the answer.
    let read = unsafe { libc::mincore(at.cast(), Table::part(), &mut page) };
    assert_eq!(read, 0, "{}", std::io::Error::last_os_error());
    page & 1 != 0
}

/// Which parts of the table at `base` are there, and what else the host says of it.
fn about(base: *mut u8, there: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &number in there {
        match runs.last_mut() {
            Some((from, count)) if *from + *count == number => *count += 1,
            _ => runs.push((number, 1)),
        }
    }
    format!(
        "parts of {} bytes that are there (from, how many): {runs:?}{}",
        Table::part(),
        mapping(base as usize)
    )
}

/// What Linux says of the mapping that `at` is in, and of huge pages. It counts the memory by
/// itself, not by asking for each page.
#[cfg(target_os = "linux")]
fn mapping(at: usize) -> String {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let maps = read("/proc/self/smaps");
    let mut told = String::new();
    let mut ours = false;
    for line in maps.lines() {
        let range = line
            .split(' ')
            .next()
            .and_then(|range| range.split_once('-'));
        if let Some((Ok(from), Ok(to))) =
            range.map(|(a, b)| (usize::from_str_radix(a, 16), usize::from_str_radix(b, 16)))
        {
            ours = (from..to).contains(&at);
        }
        if ours {
            told += &format!("\n{line}");
        }
    }
    for file in ["enabled", "shmem_enabled", "defrag", "khugepaged/defrag"] {
        let path = format!("/sys/kernel/mm/transparent_hugepage/{file}");
        told += &format!("\n{path}: {}", read(&path).trim());
    }
    told + "\n" + read("/proc/version").trim()
}

#[cfg(not(target_os = "linux"))]
fn mapping(_at: usize) -> String {
    String::new()
}

/// What the page tables have for the `len` bytes at `at`, in words.
#[cfg(target_os = "linux")]
fn kinds(at: *mut u8, len: usize) -> String {
    let found = match scan(at, len, false) {
        Ok(found) => found,
        Err(error) => return format!("not known: {error}"),
    };
    let from = at as u64;
    let part = Table::part() as u64;
    let mut told = String::new();
    for [start, end, kind] in &found {
        let names: Vec<&str> = KINDS
            .iter()
            .filter(|(bit, _)| kind & bit != 0)
            .map(|(_, name)| *name)
            .collect();
        let (first, pages) = ((start - from) / part, (end - start) / part);
        told += &format!(" {pages} from {first} ({});", names.join(", "));
    }
    told
}

#[cfg(not(target_os = "linux"))]
fn kinds(_at: *mut u8, _len: usize) -> String {
    String::new()
}

#[test]
fn nfr1_a_table_takes_the_hosts_memory_only_where_it_is_in_use() {
    let part = Table::part();
    let parts = (1 << 30) / part;
    let table = Table::new(parts * part).unwrap();
    let at = |number: usize| table.address().wrapping_add(number * part);
    assert!((0..parts).all(|number| !held(at(number))));

    let mut steps = format!("\nnew:{}", kinds(at(0), parts * part));
    table.have(3 * part, part).unwrap();
    steps += &format!("\nthere:{}", kinds(at(0), parts * part));
    // SAFETY: the part is there, and nobody else has the table.
    assert_eq!(unsafe { at(3).read_volatile() }, 0);
    steps += &format!("\nread:{}", kinds(at(0), parts * part));
    // SAFETY: as above.
    unsafe { at(3).write_volatile(7) };
    steps += &format!("\nwritten:{}", kinds(at(0), parts * part));
    assert!(held(at(3)));
    let there: Vec<usize> = (0..parts).filter(|&number| held(at(number))).collect();
    steps += &format!("\nasked for each:{}", kinds(at(0), parts * part));
    assert_eq!(there, [3], "{}{steps}", about(at(0), &there));
    // One that is there keeps what is in it.
    table.have(2 * part, 2 * part).unwrap();
    // SAFETY: as above.
    assert_eq!(unsafe { at(3).read_volatile() }, 7);

    // SAFETY: nobody touches them before they are there again.
    unsafe { table.let_go(2 * part, 2 * part) }.unwrap();
    assert!((0..parts).all(|number| !held(at(number))));
    table.have(3 * part, part).unwrap();
    // SAFETY: the part is there again.
    assert_eq!(unsafe { at(3).read_volatile() }, 0);
}
