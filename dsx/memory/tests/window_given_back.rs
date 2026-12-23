//! Pages given back where a window shows them hold no memory of the host's: the host is asked, not
//! the pool.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_memory::{Access, Pool, Window, PAGE};

/// What every host shows at least: a page of macOS on Apple silicon.
const PART: u64 = 4 * PAGE;
const PARTS: u64 = 8;

/// How many bytes of the `len` from `address` the host holds memory for.
#[cfg(windows)]
fn held(address: *const u8, len: u64) -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut asked: Vec<PSAPI_WORKING_SET_EX_INFORMATION> = (0..len / PAGE)
        .map(|page| {
            // SAFETY: the structure is plain data, and zero is a valid value of it.
            let mut one: PSAPI_WORKING_SET_EX_INFORMATION = unsafe { std::mem::zeroed() };
            one.VirtualAddress = address.wrapping_add((page * PAGE) as usize) as *mut _;
            one
        })
        .collect();
    // SAFETY: the buffer is `asked`, of the length given, and the process is this one.
    let read = unsafe {
        QueryWorkingSetEx(
            GetCurrentProcess(),
            asked.as_mut_ptr().cast(),
            std::mem::size_of_val(asked.as_slice()) as u32,
        )
    };
    assert_ne!(read, 0);
    let there = asked.iter().filter(|one| {
        // SAFETY: the call filled the attributes; bit 0 says the page is in the working set.
        let flags = unsafe { one.VirtualAttributes.Flags };
        flags & 1 != 0
    });
    there.count() as u64 * PAGE
}

/// How many bytes of the `len` from `address` the host holds memory for.
#[cfg(unix)]
fn held(address: *const u8, len: u64) -> u64 {
    // SAFETY: the call takes a plain value.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    let mut there = vec![0; (len / page) as usize];
    // SAFETY: the range is whole pages that are mapped, and the call writes a byte for each.
    let done = unsafe {
        libc::mincore(
            address.cast_mut().cast(),
            len as usize,
            there.as_mut_ptr().cast(),
        )
    };
    assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
    // Bit 0 says the page is in memory.
    let there: &[u8] = &there;
    there.iter().filter(|&&one| one & 1 != 0).count() as u64 * page
}

/// The kernel uses the records of its pages through a window. Those of free memory go back to
/// the host, which has their memory only when no address holds it, and the kernel then writes
/// them again where they are.
#[test]
fn nfr1_pages_given_back_through_a_window_hold_no_memory_and_can_be_used_again() {
    let pool = Pool::create(64 * PAGE).unwrap();
    pool.commit(0, 64 * PAGE).unwrap();
    let window = Window::reserve(256 * PAGE).unwrap();
    let shown = window.address().wrapping_add((2 * PART) as usize);
    // SAFETY: the test reads only addresses it has shown a committed page at.
    let peek = |at: u64| unsafe { shown.add(at as usize).read_volatile() };
    for part in 0..PARTS {
        window
            .show(
                (2 + part) * PART,
                &pool,
                part * PART,
                PART,
                Access::READ_WRITE,
            )
            .unwrap();
    }
    for page in 0..PARTS * PART / PAGE {
        pool.write(page * PAGE, &[5]).unwrap();
        assert_eq!(peek(page * PAGE), 5);
    }
    let all = PARTS * PART;
    assert_eq!((held(pool.address(0), all), held(shown, all)), (all, all));

    // All but the first and the last part.
    window
        .discard(3 * PART, &pool, PART, all - 2 * PART)
        .unwrap();
    assert_eq!(
        (held(pool.address(0), all), held(shown, all)),
        (2 * PART, 2 * PART),
        "the bytes the host still holds, in the pool and in the window"
    );
    assert_eq!((peek(0), peek(all - PAGE)), (5, 5));
    for part in 1..PARTS - 1 {
        // The pages are still the same ones at both addresses.
        pool.write(part * PART + 1, &[part as u8]).unwrap();
        assert_eq!(peek(part * PART + 1), part as u8);
    }
    assert!(window.discard(0, &pool, 1, PART).is_err(), "no whole page");
    assert!(window.discard(256 * PAGE, &pool, 0, PART).is_err());
}
