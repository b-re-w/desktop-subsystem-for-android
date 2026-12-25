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
    for page in [3, 600, 601, 1999] {
        assert!(owners.ready(page * PAGE));
    }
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

/// The kernel's number for a page whose bytes nobody has is beside the one for a new page.
#[test]
fn fr51_a_page_whose_bytes_are_lost_is_in_no_process_and_not_the_kernels_until_it_is_filled() {
    let owners = Owners::new(2000 * PAGE);
    assert!(owners.ready(5 * PAGE));
    owners.set(5 * PAGE, Owner::Space { space: 7, guest: 0 });
    owners.set(5 * PAGE, Owner::Lost);
    assert_eq!(owners.of(5 * PAGE), Owner::Lost);
    assert!(owners.held_by(7).is_empty());
    assert_eq!(owners.away_from(0, &mut [0; 2]), 0);
    // SAFETY: the entry's part of the table is there, and nobody writes it meanwhile.
    let entry = unsafe { *(owners.address() as *const u64).add(5 * 2) };
    assert_eq!(entry, !1, "HOSTED_PAGE_LOST of asm/host.h");
    owners.set(5 * PAGE, Owner::Kernel);
    assert_eq!(owners.of(5 * PAGE), Owner::Kernel);
}

#[test]
fn fr44_the_kernel_reads_and_writes_the_same_entries() {
    let owners = Owners::new(8 * PAGE);
    let entry = (owners.address() + 5 * 16) as *mut u64;
    assert!(owners.ready(5 * PAGE));
    // SAFETY: the entry of the sixth page, two words, while `owners` lives and its part is there.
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
        assert!(owners.ready(page * PAGE));
        owners.set(page * PAGE, Owner::Space { space, guest: 0 });
    }
    // One that reads as zeros is nobody's, and one that was brought back is the kernel's.
    assert!(owners.ready(5 * PAGE));
    owners.set(5 * PAGE, Owner::New);
    owners.set(4 * PAGE, Owner::Kernel);
    let mut room = [0; 2];
    assert_eq!(owners.away_from(0, &mut room), 2);
    assert_eq!(room, [3 * PAGE, 600 * PAGE]);
    assert_eq!(owners.away_from(room[1] + PAGE, &mut room), 1);
    assert_eq!(room[0], 1999 * PAGE);
    assert_eq!(owners.away_from(2000 * PAGE, &mut room), 0);
}

/// The kernel frees all its memory once as it starts, and reads whose each page is: an entry
/// that was only read took the host's memory, 16 bytes for each page the computer has.
#[test]
fn nfr1_the_table_takes_memory_for_the_pages_of_processes_alone() {
    let len = 32 << 30;
    let owners = Owners::new(len);
    let there = |at: u64| {
        // SAFETY: a byte for each part, while `owners` lives.
        unsafe { *((owners.there() + at / Owners::part()) as *const u8) == 1 }
    };
    let last = len - PAGE;
    for at in (0..len).step_by(1 << 20).chain([last]) {
        assert_eq!(owners.of(at), Owner::Kernel);
        owners.set(at, Owner::Kernel);
        assert!(!there(at));
    }
    assert!(owners.held_by(7).is_empty());
    assert_eq!(owners.held_bytes(), 0);

    // One page of a process: one part, whichever page it is.
    let one = Owner::Space { space: 7, guest: 0 };
    assert!(owners.ready(last));
    assert!(owners.ready(last));
    owners.set(last, one);
    assert!(there(last));
    let part = owners.held_bytes();
    assert_eq!(part * PAGE / 16, Owners::part());
    assert!(!owners.ready(len), "there is no such page");

    // Free memory that is less than the part speaks of leaves it, and the whole takes it.
    let from = len - Owners::part();
    assert_eq!(owners.leave(from + PAGE, Owners::part() - PAGE), 0);
    owners.let_go(from + PAGE, Owners::part() - PAGE);
    assert_eq!(owners.of(last), one);
    owners.set(last, Owner::Kernel);

    // Not before it was said to be there no more. From then on nobody new looks at it, and who
    // did before still can.
    owners.let_go(from, Owners::part());
    assert!(there(last));
    assert_eq!(owners.leave(from, Owners::part()), 1);
    assert_eq!(owners.leave(from, Owners::part()), 0);
    assert!(!there(last));
    assert_eq!(owners.of(last), Owner::Kernel);
    assert_eq!(owners.held_bytes(), part);
    owners.let_go(from, Owners::part());
    assert_eq!(owners.held_bytes(), 0);
    assert!(!there(last));

    // It is new when it comes back.
    assert!(owners.ready(last));
    assert_eq!(owners.of(last), Owner::Kernel);
    assert_eq!(owners.held_bytes(), part);
}

/// The kernel looks at the mark as it frees a page: it stays however the page comes and goes.
#[test]
fn lfr8_a_page_a_driver_may_hold_is_marked_until_it_is_let_go() {
    let owners = Owners::new(8 * PAGE);
    let held = Owner::Space {
        space: 9,
        guest: 0x7000,
    };
    assert!(!owners.release(5 * PAGE));
    owners.hold(5 * PAGE);
    assert_eq!(owners.of(5 * PAGE), Owner::Kernel);
    let entry = (owners.address() + 5 * 16) as *const u64;
    // SAFETY: the second word of the sixth page's entry, while `owners` lives.
    assert_eq!(unsafe { entry.add(1).read_volatile() } & 1, 1);
    owners.set(5 * PAGE, held);
    assert_eq!(
        owners.of(5 * PAGE),
        held,
        "the mark is no part of the address"
    );
    owners.set(5 * PAGE, Owner::Kernel);
    assert!(owners.release(5 * PAGE));
    assert!(!owners.release(5 * PAGE), "said once");
    owners.double(5 * PAGE);
    assert!(owners.is_double(5 * PAGE) && !owners.release(5 * PAGE));
    assert!(!owners.is_double(5 * PAGE));
}

/// Where the host has no memory for a part of the table, every page the part speaks of counts as
/// held, and no memory is taken to say so. A part that comes after knows it of each page.
#[test]
fn lfr8_a_mark_the_host_has_no_memory_for_holds_for_the_whole_part() {
    let part = Owners::part();
    let owners = Owners::new(3 * part);
    let byte = |at: u64| {
        // SAFETY: a byte for each part, while `owners` lives.
        unsafe { *((owners.there() + at / part) as *const u8) }
    };
    assert!(owners.hold_part(part + PAGE));
    assert_eq!((byte(0), byte(part), byte(2 * part)), (0, 3, 0));
    assert_eq!(owners.held_bytes(), 0);
    assert_eq!(owners.of(part + PAGE), Owner::Kernel);
    for at in [part, 2 * part - PAGE] {
        assert!(owners.release(at) && owners.release(at), "it is not known");
    }
    assert!(!owners.release(0) && !owners.release(2 * part));

    assert!(owners.ready(part));
    assert_eq!(byte(part), 1);
    assert!(!owners.hold_part(part), "a page of it has its own mark");
    for at in [part, 2 * part - PAGE] {
        assert!(owners.release(at));
        assert!(!owners.release(at), "said once");
    }
}
