//! What the kernel uses at addresses of its own alone holds the host's memory only while it is
//! in use: the host is asked, not the window.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_memory::{Access, Pool, Window, PAGE};

const MIB: u64 = 1 << 20;
const OWN: u64 = 256 * MIB;
const USED: u64 = 32 * MIB;

/// The bytes of this process's own that the host has in memory for it, and those it has promised
/// to have for it, where it promises any.
#[cfg(windows)]
fn held() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut read: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&read) as u32;
    // SAFETY: the buffer is `read`, of the size given, and the process is this one.
    let done = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut read, size) };
    assert_ne!(done, 0);
    (read.WorkingSetSize as u64, read.PagefileUsage as u64)
}

#[cfg(target_os = "linux")]
fn held() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("RssAnon:"));
    let kib = line.and_then(|line| line.split_whitespace().nth(1));
    (kib.unwrap().parse::<u64>().unwrap() << 10, 0)
}

#[cfg(target_os = "macos")]
fn held() -> (u64, u64) {
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut read: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is `read`, of the kind asked for, and the process is this one.
    let done = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V2,
            std::ptr::from_mut(&mut read).cast(),
        )
    };
    assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
    (read.ri_phys_footprint, 0)
}

/// How many of the `len` bytes from `address` are in the host's memory, whoever it counts them for.
/// The footprint of a process leaves out pages that the host may take but has not taken.
#[cfg(target_os = "macos")]
fn in_memory(address: *const u8, len: u64) -> u64 {
    // SAFETY: the call takes a plain value.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    let mut there = vec![0; (len / page) as usize];
    // SAFETY: the range is whole pages that are mapped, and the call writes a byte for each.
    let done = unsafe { libc::mincore(address.cast(), len as usize, there.as_mut_ptr()) };
    assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
    // In memory, or put away by the host, which is memory too.
    there.iter().filter(|&&one| one & 0x21 != 0).count() as u64 * page
}

#[test]
fn nfr1_a_windows_own_memory_is_the_hosts_again_once_it_is_given_back() {
    let window = Window::reserve(OWN + 64 * PAGE).unwrap();
    let before = held();
    window.own(0, OWN).unwrap();
    let reserved = held();
    assert!(
        reserved.0 < before.0 + 4 * MIB && reserved.1 < before.1 + 4 * MIB,
        "addresses alone took memory: {before:?}, then {reserved:?}"
    );

    window.commit(0, USED).unwrap();
    // SAFETY: the test touches only pages it has committed.
    let byte = |page: u64| unsafe { window.address().add((page * PAGE) as usize) };
    for page in 0..USED / PAGE {
        // SAFETY: as above.
        unsafe { byte(page).write_volatile(5) };
    }
    let used = held();
    assert!(
        used.0 >= reserved.0 + USED - 4 * MIB,
        "the pages are not counted: {reserved:?}, then {used:?}"
    );

    // All but the first block goes, and the block keeps what is in it.
    window.discard(64 * PAGE, USED - 64 * PAGE).unwrap();
    let after = held();
    assert!(
        after.0 < reserved.0 + 4 * MIB,
        "the host still holds what was given back: {reserved:?}, {used:?}, then {after:?}"
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        in_memory(window.address(), USED),
        64 * PAGE,
        "the host still has what was given back in memory"
    );
    // SAFETY: as above.
    assert_eq!(unsafe { byte(63).read_volatile() }, 5);

    // Who still looks at what went back reads it, and what is written there is there.
    // SAFETY: as above.
    let read = unsafe { byte(65).read_volatile() };
    assert!(read == 0 || read == 5, "{read}");
    // SAFETY: as above.
    unsafe {
        byte(64).write_volatile(7);
        assert_eq!(byte(64).read_volatile(), 7);
    }

    // What is used again counts again, and goes back again, though nothing committed it anew. A
    // commit of what is there leaves it as it is.
    for page in 64..USED / PAGE {
        // SAFETY: as above.
        unsafe { byte(page).write_volatile(9) };
    }
    window.commit(0, USED).unwrap();
    // SAFETY: as above.
    assert_eq!(
        unsafe { (byte(64).read_volatile(), byte(63).read_volatile()) },
        (9, 5)
    );
    let again = held();
    assert!(
        again.0 >= reserved.0 + USED - 4 * MIB,
        "the pages are not counted again: {reserved:?}, then {again:?}"
    );
    window.discard(64 * PAGE, USED - 64 * PAGE).unwrap();
    let after = held();
    assert!(
        after.0 < reserved.0 + 4 * MIB,
        "the host still holds what was given back twice: {reserved:?}, then {after:?}"
    );
    #[cfg(target_os = "macos")]
    assert_eq!(in_memory(window.address(), USED), 64 * PAGE);
}

/// What was written before a page was committed is in it afterwards.
#[test]
fn fr48_a_commit_of_a_windows_own_memory_keeps_what_was_written() {
    let window = Window::reserve(64 * PAGE).unwrap();
    window.own(0, 32 * PAGE).unwrap();
    #[cfg(windows)]
    window.commit(0, PAGE).unwrap();
    // SAFETY: the page is the window's own, and there: at once, or as just committed.
    unsafe { window.address().write_volatile(3) };
    window.commit(0, 32 * PAGE).unwrap();
    // SAFETY: as above.
    assert_eq!(unsafe { window.address().read_volatile() }, 3);
}

#[test]
fn fr48_a_windows_own_memory_and_what_it_shows_stay_apart() {
    let pool = Pool::create(16 * PAGE).unwrap();
    pool.commit(0, 16 * PAGE).unwrap();
    let window = Window::reserve(64 * PAGE).unwrap();
    assert!(window.commit(0, PAGE).is_err(), "nothing is its own yet");
    assert!(window.own(PAGE, 16 * PAGE).is_err(), "no whole block");
    window.own(0, 32 * PAGE).unwrap();
    assert!(window.own(32 * PAGE, 16 * PAGE).is_err(), "only once");
    assert!(window.commit(31 * PAGE, 2 * PAGE).is_err());
    assert!(window.discard(32 * PAGE, PAGE).is_err());
    let show = |at| window.show(at, &pool, 0, 16 * PAGE, Access::READ_WRITE);
    assert!(show(16 * PAGE).is_err());
    show(32 * PAGE).unwrap();
    pool.write(0, &[9]).unwrap();
    // SAFETY: the page is shown, and was just written.
    let read = unsafe { window.address().add(32 * PAGE as usize).read_volatile() };
    assert_eq!(read, 9);
}
