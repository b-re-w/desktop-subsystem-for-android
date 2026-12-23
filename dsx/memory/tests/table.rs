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

#[cfg(not(windows))]
fn held(at: *mut u8) -> bool {
    let mut page = 0;
    // SAFETY: one page of a mapping of this process, and one byte for the answer.
    let read = unsafe { libc::mincore(at.cast(), Table::part(), &mut page) };
    assert_eq!(read, 0, "{}", std::io::Error::last_os_error());
    page & 1 != 0
}

#[test]
fn nfr1_a_table_takes_the_hosts_memory_only_where_it_is_in_use() {
    let part = Table::part();
    let parts = (1 << 30) / part;
    let table = Table::new(parts * part).unwrap();
    let at = |number: usize| table.address().wrapping_add(number * part);
    assert!((0..parts).all(|number| !held(at(number))));

    table.have(3 * part, part).unwrap();
    // SAFETY: the part is there, and nobody else has the table.
    unsafe {
        assert_eq!(at(3).read_volatile(), 0);
        at(3).write_volatile(7);
    }
    assert!(held(at(3)));
    assert_eq!((0..parts).filter(|&number| held(at(number))).count(), 1);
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
