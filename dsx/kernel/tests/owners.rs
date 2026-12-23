//! Where the bytes of the kernel's pages are, as the kernel and its host both read it.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_kernel::owners::{Owner, Owners};
use dsx_memory::PAGE;

#[test]
fn fr44_a_page_is_the_kernels_until_a_process_has_it_and_again_after() {
    let owners = Owners::new(2000 * PAGE);
    let one = Owner::Space {
        space: 7,
        guest: 0x40_0000,
    };
    assert_eq!(owners.of(0), Owner::Kernel);
    owners.set(3 * PAGE, Owner::New);
    owners.set(1999 * PAGE, one);
    owners.set(600 * PAGE, one);
    owners.set(601 * PAGE, Owner::Space { space: 8, guest: 0 });
    assert_eq!(owners.of(3 * PAGE), Owner::New);
    assert_eq!(owners.of(1999 * PAGE), one);
    assert_eq!(owners.held_by(7), [600 * PAGE, 1999 * PAGE]);
    owners.set(600 * PAGE, Owner::Kernel);
    assert_eq!(owners.of(600 * PAGE), Owner::Kernel);
    assert_eq!(owners.held_by(7), [1999 * PAGE]);
}

#[test]
fn fr44_the_kernel_reads_and_writes_the_same_entries() {
    let owners = Owners::new(8 * PAGE);
    let entry = (owners.address() + 5 * 16) as *mut u64;
    // SAFETY: the entry of the sixth page, two words, while `owners` lives.
    unsafe { entry.write_volatile(u64::MAX) };
    assert_eq!(owners.of(5 * PAGE), Owner::New);
    let held = Owner::Space {
        space: 9,
        guest: 0x7000,
    };
    owners.set(5 * PAGE, held);
    // SAFETY: as above.
    assert_eq!(
        unsafe { [entry.read_volatile(), entry.add(1).read_volatile()] },
        [9, 0x7000]
    );
}

#[test]
fn nfr1_the_pages_in_the_memory_of_a_process_are_named_a_part_at_a_time() {
    let owners = Owners::new(2000 * PAGE);
    let held = [3u64, 4, 600, 1999];
    for (space, page) in (1..).zip(held) {
        owners.set(page * PAGE, Owner::Space { space, guest: 0 });
    }
    // One that reads as zeros is nobody's, and one that was brought back is the kernel's.
    owners.set(5 * PAGE, Owner::New);
    owners.set(4 * PAGE, Owner::Kernel);
    let mut room = [0; 2];
    assert_eq!(owners.away_from(0, &mut room), 2);
    assert_eq!(room, [3 * PAGE, 600 * PAGE]);
    assert_eq!(owners.away_from(room[1] + PAGE, &mut room), 1);
    assert_eq!(room[0], 1999 * PAGE);
    assert_eq!(owners.away_from(2000 * PAGE, &mut room), 0);
    assert_eq!(owners.away_in(0, 16 * PAGE), PAGE);
    assert_eq!(owners.away_in(592 * PAGE, 16 * PAGE), PAGE);
    assert_eq!(owners.away_in(16 * PAGE, 16 * PAGE), 0);
}
