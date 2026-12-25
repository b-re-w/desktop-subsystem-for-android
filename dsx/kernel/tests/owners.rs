//! Where the bytes of the kernel's pages are, as the kernel and its host both read it.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_kernel::owners::{Owner, Owners};
use dsx_memory::PAGE;
use std::sync::atomic::{AtomicU64, Ordering};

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

/// The host is asked to let go of each page that may hold something, in as few runs as they lie, and
/// of no page twice while nobody writes there.
#[test]
fn nfr4_only_pages_that_may_hold_something_are_let_go_of() {
    let owners = Owners::new(2000 * PAGE);
    assert!(owners.ready(100 * PAGE));
    let asked = |takes: bool| {
        let mut runs = Vec::new();
        owners.empty(100 * PAGE, 8, |at, pages| {
            runs.push((at / PAGE, pages));
            takes
        });
        runs
    };
    assert_eq!(asked(false), [(100, 8)]);
    assert_eq!(asked(true), [(100, 8)], "the host did not take them before");
    assert_eq!(asked(true), []);
    owners.written(100 * PAGE);
    owners.written(103 * PAGE);
    owners.written(104 * PAGE);
    owners.written(107 * PAGE);
    assert_eq!(asked(true), [(100, 1), (103, 2), (107, 1)]);
    assert_eq!(asked(true), []);

    // It is the page's place that holds nothing, whoever has the page.
    let one = Owner::Space {
        space: 7,
        guest: 0x40_0000,
    };
    owners.set(101 * PAGE, one);
    assert_eq!(owners.of(101 * PAGE), one);
    owners.set(101 * PAGE, Owner::Kernel);
    assert!(!owners.release(101 * PAGE));
    assert_eq!(asked(true), []);
    // A process with its page at two addresses has it in the kernel's memory.
    owners.set(101 * PAGE, one);
    owners.double(101 * PAGE);
    assert_eq!(asked(true), [(101, 1)]);
}

/// The kernel writes in the entry that it took a page which held nothing, and the page then goes to a
/// process with nothing written there.
#[test]
fn nfr4_a_page_the_kernel_did_not_write_is_not_let_go_of() {
    let owners = Owners::new(8 * PAGE);
    assert!(owners.ready(5 * PAGE));
    let mut asked = 0;
    let mut empty = || {
        owners.empty(5 * PAGE, 1, |_, _| {
            asked += 1;
            true
        });
        asked
    };
    assert_eq!(empty(), 1);
    // HOSTED_PAGE_EMPTY becomes HOSTED_PAGE_UNWRITTEN of asm/host.h.
    // SAFETY: the second word of the entry, while `owners` lives and its part is there.
    let word = unsafe { &*((owners.address() + 5 * 16 + 8) as *const AtomicU64) };
    assert_eq!(word.swap(8, Ordering::Relaxed), 4);
    owners.unwritten(5 * PAGE);
    let told = u32::from(cfg!(target_os = "macos"));
    assert_eq!(empty(), 1 + told);
    word.store(8, Ordering::Relaxed);
    assert_eq!(empty(), 2 + told, "it may have been written since");
}

/// Nearly every page of a process has one of the marks that say of its place in the kernel's memory that
/// it holds nothing. Such a page does not keep the memory around it, and one that a driver may hold, or
/// that its process has at two addresses, does.
#[test]
fn nfr1_a_page_whose_place_holds_nothing_does_not_keep_the_piece_around_it() {
    let owners = Owners::new(8 * PAGE);
    assert!(owners.ready(0));
    let own = Owner::Space {
        space: 7,
        guest: 0x40_0000,
    };
    owners.set(0, own);
    owners.set(PAGE, Owner::New);
    owners.empty(0, 2, |_, _| true);
    assert!(owners.are_away(0, 0b11));
    // The kernel took the second and wrote nothing there: HOSTED_PAGE_UNWRITTEN of asm/host.h.
    // SAFETY: the second word of its entry, while `owners` lives and its part is there.
    let word = unsafe { &*((owners.address() + 16 + 8) as *const AtomicU64) };
    assert_eq!(word.swap(8, Ordering::Relaxed), 4);
    assert!(owners.are_away(0, 0b11));

    assert!(!owners.are_away(0, 0b111), "the third is the kernel's");
    owners.double(0);
    assert!(!owners.are_away(0, 0b11) && owners.are_away(0, 0b10));
    owners.hold(PAGE);
    assert!(!owners.are_away(0, 0b10));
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
    assert!((owners.let_go(from + PAGE, Owners::part() - PAGE)).is_empty());
    assert_eq!(owners.of(last), one);
    owners.set(last, Owner::Kernel);

    // Not before it was said to be there no more. From then on nobody new looks at it, and who
    // did before still can.
    assert!(owners.let_go(from, Owners::part()).is_empty());
    assert!(there(last));
    assert_eq!(owners.leave(from, Owners::part()), 1);
    assert_eq!(owners.leave(from, Owners::part()), 0);
    assert!(!there(last));
    assert_eq!(owners.of(last), Owner::Kernel);
    assert_eq!(owners.held_bytes(), part);
    owners.free_pieces(&owners.let_go(from, Owners::part()));
    assert_eq!(owners.held_bytes(), 0);
    assert!(!there(last));

    // It is new when it comes back.
    assert!(owners.ready(last));
    assert_eq!(owners.of(last), Owner::Kernel);
    assert_eq!(owners.held_bytes(), part);
}

/// The kernel's code in a compartment gives a new page to its process with nothing claimed, while the
/// kernel's process wants the page for something else. One of them has it, and the other sees that.
#[test]
fn x_fr33_a_new_page_goes_one_way_whoever_asks() {
    let owners = Owners::new(8 * PAGE);
    let at = 3 * PAGE;
    let its = |space: u64| Owner::Space {
        space,
        guest: space << 20,
    };
    assert!(!owners.from_new(at, its(1)), "there is no entry");
    assert!(owners.ready(at));
    assert!(!owners.from_new(at, its(1)), "it is the kernel's");
    for _ in 0..2000 {
        owners.set(at, Owner::New);
        let start = std::sync::Barrier::new(4);
        let won: Vec<u64> = std::thread::scope(|scope| {
            // One marks the page meanwhile, which is said in the same entry.
            scope.spawn(|| {
                start.wait();
                owners.hold(at);
            });
            let threads = [1, 2, 3].map(|space| {
                let (owners, start) = (&owners, &start);
                scope.spawn(move || {
                    start.wait();
                    owners.from_new(at, its(space)).then_some(space)
                })
            });
            (threads.into_iter())
                .filter_map(|it| it.join().unwrap())
                .collect()
        });
        assert_eq!(won.len(), 1);
        assert_eq!(owners.of(at), its(won[0]));
        assert!(owners.release(at), "the mark is lost");
    }
    owners.set(at, Owner::New);
    assert!(owners.from_new(at, Owner::Kernel));
    assert_eq!(owners.of(at), Owner::Kernel);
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
