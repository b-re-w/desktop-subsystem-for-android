//! Addresses are not memory: a window far larger than what is in it costs the host nothing, neither
//! memory nor the promise of it, page tables and the window's own records included.
#![cfg(any(windows, target_os = "linux"))]

use dsx_memory::{Access, Pool, Window, PAGE};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
/// What a kernel for x86-64 has for itself at most: a whole entry of its top table.
const ADDRESSES: u64 = 512 * GIB;
/// More than the pages shown here, their tables and the window's records take.
const LITTLE: u64 = 4 * MIB;

/// The bytes the host has in memory for this process or has promised it, whichever is more.
#[cfg(windows)]
fn held() -> u64 {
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
    let pools = read.QuotaPagedPoolUsage + read.QuotaNonPagedPoolUsage;
    (read.WorkingSetSize.max(read.PagefileUsage) + pools) as u64
}

/// The bytes of this process's own that the host has in memory for it, and of its page tables.
#[cfg(target_os = "linux")]
fn held() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let kib = |name: &str| {
        let line = status.lines().find(|line| line.starts_with(name)).unwrap();
        let number = line.split_whitespace().nth(1).unwrap();
        number.parse::<u64>().unwrap()
    };
    (kib("RssAnon:") + kib("VmPTE:")) << 10
}

#[test]
fn nfr1_addresses_that_show_nothing_cost_the_host_nothing() {
    let pool = Pool::create(16 * PAGE).unwrap();
    pool.commit(0, 16 * PAGE).unwrap();
    pool.write(PAGE, &[7]).unwrap();
    let before = held();
    let window = Window::reserve(ADDRESSES).unwrap();
    let reserved = held();
    assert!(
        reserved < before + LITTLE,
        "addresses alone took memory: {before} bytes, then {reserved}"
    );

    // Pages far apart, the last one of the window among them, and what is known of each goes with it.
    let last = ADDRESSES - PAGE;
    let places = [0, 3 * PAGE, 200 * GIB, 200 * GIB + 2 * MIB, last];
    for _ in 0..2 {
        for at in places {
            window
                .show(at, &pool, PAGE, PAGE, Access::READ_WRITE)
                .unwrap();
            // SAFETY: the page was just shown, and the pool has it.
            let read = unsafe { window.address().add(at as usize).read_volatile() };
            assert_eq!(read, 7);
        }
        let shown = held();
        assert!(
            shown < reserved + LITTLE,
            "five pages took more than themselves: {reserved} bytes, then {shown}"
        );
        // Part of it, then all, most of which shows nothing.
        window.hide(PAGE, 4 * PAGE).unwrap();
        // SAFETY: the page is still shown.
        assert_eq!(unsafe { window.address().read_volatile() }, 7);
        window.hide(0, ADDRESSES).unwrap();
    }
}
