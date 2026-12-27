//! What is looked after from outside when the host has no more mappings for the process: what it began and
//! refused can be undone, so nobody has to end the process for it. Alone in its program, as the whole program
//! is without mappings meanwhile.
#![cfg(target_os = "linux")]

use dsx_memory::outside::offer;
use dsx_memory::PAGE;
use std::io::Error;

fn map(pages: u64, protection: libc::c_int, flags: libc::c_int) -> u64 {
    let flags = flags | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
    let none = std::ptr::null_mut();
    // SAFETY: new memory, wherever the host chooses.
    let at = unsafe { libc::mmap(none, (pages * PAGE) as usize, protection, flags, -1, 0) };
    assert_ne!(at, libc::MAP_FAILED, "{}", Error::last_os_error());
    at as u64
}

fn unmap(at: u64, pages: u64) {
    // SAFETY: the mapping is the test's own, and nothing of it is used after this.
    let done = unsafe { libc::munmap(at as *mut _, (pages * PAGE) as usize) };
    assert_eq!(done, 0, "{}", Error::last_os_error());
}

#[test]
fn nfr5_what_the_host_refused_at_its_limit_of_mappings_can_be_undone() {
    let Ok(outside) = offer() else {
        println!("this host lets nobody change a process's memory from outside");
        return;
    };
    let most: u64 = std::fs::read_to_string("/proc/sys/vm/max_map_count")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let both = libc::PROT_READ | libc::PROT_WRITE;
    let (new, old) = (
        map(8, both, libc::MAP_PRIVATE),
        map(8, both, libc::MAP_PRIVATE),
    );
    outside.look_after(old, 8 * PAGE).unwrap();
    // Each of these is a mapping of its own, wherever it is.
    let alone = [0; 2].map(|_| map(1, both, libc::MAP_SHARED));
    let fill = map(2 * most, libc::PROT_NONE, libc::MAP_PRIVATE);
    let full = (0..most).find_map(|page| {
        let at = (fill + 2 * page * PAGE) as *mut _;
        // SAFETY: the page is one of `fill`, which nothing uses.
        match unsafe { libc::mprotect(at, PAGE as usize, libc::PROT_READ) } {
            0 => None,
            _ => Error::last_os_error().raw_os_error(),
        }
    });

    // With one mapping left each request gets as far as its first end, and is refused at its second.
    let mut results = [const { (None, None) }; 2];
    for (which, result) in results.iter_mut().enumerate() {
        unmap(alone[which], 1);
        *result = match which {
            0 => (
                outside.look_after(new + 2 * PAGE, 2 * PAGE).err(),
                outside.forget(new + 2 * PAGE, 2 * PAGE).err(),
            ),
            _ => (
                outside.forget(old + 2 * PAGE, 2 * PAGE).err(),
                outside.look_after(old + 2 * PAGE, 2 * PAGE).err(),
            ),
        };
    }
    // Only now is there room to say anything.
    unmap(fill, 2 * most);
    assert_eq!(full, Some(libc::ENOMEM));
    for (refused, undone) in results {
        let refused = refused.and_then(|error| error.raw_os_error());
        assert_eq!(refused, Some(libc::ENOMEM));
        assert!(undone.is_none(), "{undone:?}");
    }
}
