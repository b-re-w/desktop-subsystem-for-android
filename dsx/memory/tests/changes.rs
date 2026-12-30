//! The queue that carries the kernel's changes of an address space to its process.
#![cfg(windows)]

use dsx_memory::{Access, Change, Changes, Opens, Pool, PAGE, QUEUE_FILES, VIEW};
use std::sync::Arc;

fn change(number: u64) -> Change {
    if number % 37 == 0 {
        Change::Shown {
            guest: number * PAGE,
            pages: number + 1,
            at: number << 33,
            access: Access::READ,
        }
    } else if number % 31 == 0 {
        Change::CopyFile {
            at: number << 33,
            file: 0xF000_0000 | number as u32,
            from: (number + 1) * PAGE,
        }
    } else if number % 23 == 0 {
        Change::Copy {
            at: number << 33,
            from: (number + 1) * PAGE,
        }
    } else if number % 3 == 0 {
        Change::Unmap {
            guest: number * PAGE,
            pages: number + 1,
        }
    } else if number % 5 == 0 {
        Change::MapFile {
            guest: number * PAGE,
            pages: number + 1,
            file: 0xF000_0000 | number as u32,
            at: number << 33,
            access: Access::READ,
        }
    } else if number % 7 == 0 {
        Change::MapOwn {
            guest: number * PAGE,
            pages: number + 1,
            at: number << 33,
            own: (number % 64) * PAGE,
            access: Access::READ_WRITE,
        }
    } else if number % 29 == 0 {
        Change::Give {
            at: number << 33,
            handle: number << 40,
            stays: number % 2 == 0,
            there: 0x8000 | number as u16,
        }
    } else if number % 11 == 0 {
        Change::Bring {
            guest: number * PAGE,
            pages: number + 1,
            at: number << 33,
            own: (number % 64 + 1) * PAGE,
        }
    } else if number % 17 == 0 {
        Change::Home {
            guest: number * PAGE,
            pages: number + 1,
            at: number << 33,
            own: (number % 64 + 1) * PAGE,
        }
    } else if number % 13 == 0 {
        Change::Drop {
            pages: number + 1,
            at: number << 33,
            own: (number % 64 + 1) * PAGE,
        }
    } else if number % 19 == 0 {
        Change::ReadOnly {
            guest: number * PAGE,
            pages: number + 1,
        }
    } else {
        Change::Map {
            guest: number * PAGE,
            pages: number + 1,
            at: (number % 8) * PAGE,
            access: [Access::READ, Access::READ_WRITE, Access::READ_EXECUTE][number as usize % 3],
        }
    }
}

#[test]
fn fr48_changes_arrive_in_order_and_once_through_another_view_of_the_pool() {
    let pool = Arc::new(Pool::create(16 * PAGE).unwrap());
    pool.commit(4 * PAGE, PAGE).unwrap();
    let other = Arc::new(opened(&pool));
    let kernel = Changes::new(pool, 4 * PAGE, 1);
    let process = Changes::new(other, 4 * PAGE, 1);

    assert!(process.take().is_empty());
    // More rounds than the queue is long, so the records wrap.
    let mut next = 0;
    for round in 0..40 {
        let count = round % 7 + 1;
        for number in next..next + count {
            assert!(kernel.push(change(number)));
        }
        let expected: Vec<Change> = (next..next + count).map(change).collect();
        assert_eq!(process.take(), expected);
        assert!(process.take().is_empty());
        next += count;
    }
    assert!(next > kernel.capacity());
}

#[test]
fn fr48_a_full_queue_takes_no_more_until_the_process_applies_it() {
    let pool = Arc::new(Pool::create(4 * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    let queue = Changes::new(pool, 0, 1);
    for number in 0..queue.capacity() {
        assert!(queue.push(change(number)));
    }
    assert!(!queue.push(change(999)));
    assert_eq!(queue.take().len() as u64, queue.capacity());
    assert!(queue.push(change(999)));
    assert_eq!(queue.take(), [change(999)]);
}

#[test]
fn x_fr2_a_queue_that_is_not_whole_in_the_pool_is_refused() {
    let pool = Arc::new(Pool::create(4 * PAGE).unwrap());
    pool.commit(0, 4 * PAGE).unwrap();
    for (at, pages) in [
        (0, 0),
        (1, 1),
        (0, 5),
        (3 * PAGE, 2),
        (PAGE, u64::MAX / PAGE + 1),
    ] {
        let made = std::panic::catch_unwind(|| drop(Changes::new(pool.clone(), at, pages)));
        assert!(made.is_err(), "{pages} pages from {at}");
    }
    drop(Changes::new(pool, 3 * PAGE, 1));
}

/// The kernel's code in a compartment writes a record and the count as `struct hosted_queue` has them.
/// What the kernel's process queues next goes behind it.
/// Where the files are that the process has a handle of, and behind them the first change, in words from the
/// beginning of a queue.
const FILES_AT: u64 = 10;
/// The bits of the pieces, 64 words behind the files.
const SHOWN_AT: u64 = FILES_AT + 2 * QUEUE_FILES as u64;
const RECORDS: u64 = SHOWN_AT + 64;

/// The kernel's code has the program have a page of the kernel's memory, and says in which piece it is. The host's side
/// finds the bit of that piece and of no other, also where the piece is a part of a larger one that is looked at.
#[test]
fn x_fr33_a_piece_that_the_kernels_code_showed_a_page_of_is_known() {
    let pool = Arc::new(Pool::create(4 * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    let words = pool.address(0).cast::<u64>();
    // SAFETY: the words are in the queue's page, which this test alone has.
    let write = |at: u64, what: u64| unsafe { words.add(at as usize).write_volatile(what) };
    let kernel = Changes::new(pool.clone(), 0, 1).shared();
    let process = Changes::new(pool.clone(), 0, 1);
    let piece = |number: u64| number * VIEW;
    assert!(!kernel.shows(0, piece(4096)));
    // Piece 70, and 4096 further on the one that has the same bit.
    write(SHOWN_AT + 1, 1 << 6);
    assert!(kernel.shows(piece(70), VIEW) && kernel.shows(piece(4096 + 70), VIEW));
    assert!(!kernel.shows(piece(69), VIEW) && !kernel.shows(piece(71), VIEW));
    assert!(kernel.shows(piece(64), 32 * VIEW) && !kernel.shows(piece(96), 32 * VIEW));
    // To be read, mapped, and by that code.
    let flags = 1 | 1 << 8 | 1 << 22;
    let at = piece(70) + 3 * PAGE;
    for (field, what) in [0x7000, 1, at, flags].into_iter().enumerate() {
        write(RECORDS + field as u64, what);
    }
    write(0, 1);
    write(4, 1);
    let shown = Change::Shown {
        guest: 0x7000,
        pages: 1,
        at,
        access: Access::READ,
    };
    assert_eq!(process.take(), [shown]);
}

/// The kernel's code in a process's compartment attaches a page of a file by the process's own handle, which
/// it finds beside the changes by what the kernel calls the file.
#[test]
fn x_fr33_the_kernels_code_is_told_of_files_and_has_pages_of_them_attached() {
    let pool = Arc::new(Pool::create(4 * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    let words = pool.address(0).cast::<u64>();
    // SAFETY: the words are in the queue's page, which this test alone has.
    let read = |at: u64| unsafe { words.add(at as usize).read_volatile() };
    // SAFETY: as above.
    let write = |at: u64, what: u64| unsafe { words.add(at as usize).write_volatile(what) };
    let said = || -> Vec<(u64, u64)> {
        (0..QUEUE_FILES as u64)
            .map(|file| (read(FILES_AT + 2 * file), read(FILES_AT + 2 * file + 1)))
            .collect()
    };
    let kernel = Changes::new(pool.clone(), 0, 1).shared();
    let process = Changes::new(pool.clone(), 0, 1);
    assert_eq!(said(), [(0, 0); QUEUE_FILES]);

    // SAFETY: the queue's page is there.
    unsafe { Changes::names_files(pool.address(0), &[(0x5000, 0xF000_0010), (0x6000, 8)]) };
    assert_eq!(said()[..2], [(0x5000, 0xF000_0010), (0x6000, 8)]);
    // To be read and run, mapped, and a file's.
    let flags = 1 | 4 | 1 << 8 | 1 << 9 | read(FILES_AT + 1) << 32;
    for (field, what) in [0x7000, 3, 1 << 33, flags].into_iter().enumerate() {
        write(RECORDS + field as u64, what);
    }
    write(0, 1);
    write(4, 1);
    let page = Change::MapFile {
        guest: 0x7000,
        pages: 3,
        file: 0xF000_0010,
        at: 1 << 33,
        access: Access::READ_EXECUTE,
    };
    assert_eq!(process.take(), [page]);
    assert!(kernel.applied_since(1));

    // One that is said no more is not there, whatever was said before.
    // SAFETY: as above.
    unsafe { Changes::names_files(pool.address(0), &[(0x6000, 8)]) };
    assert_eq!(said()[..2], [(0x6000, 8), (0, 0)]);
}

#[test]
fn x_fr33_a_queue_that_both_sides_write_is_one_queue() {
    let pool = Arc::new(Pool::create(4 * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    let words = pool.address(0).cast::<u64>();
    // SAFETY: the words are in the queue's page, which this test alone has.
    let (read, write) = unsafe {
        (
            |at: u64| words.add(at as usize).read_volatile(),
            |at: u64, what: u64| words.add(at as usize).write_volatile(what),
        )
    };
    let kernel = Changes::new(pool.clone(), 0, 1).shared();
    let process = Changes::new(pool.clone(), 0, 1);
    assert_eq!(read(3), kernel.capacity());
    assert!(kernel.push(change(1)));

    let number = read(0);
    let (guest, at) = (0x7000, 9 * PAGE);
    // To be read and written, mapped, and the process's own.
    let flags = 1 | 2 | 1 << 8 | 1 << 10 | (at / PAGE) << 32;
    for (field, what) in [guest, 1, at, flags].into_iter().enumerate() {
        write(RECORDS + 4 * (number % read(3)) + field as u64, what);
    }
    write(0, number + 1);
    // Two pages that are not written any more.
    for (field, what) in [guest, 2, 0, 1 << 16].into_iter().enumerate() {
        write(RECORDS + 4 * ((number + 1) % read(3)) + field as u64, what);
    }
    // One where nothing is any more.
    for (field, what) in [guest, 1, 0, 0].into_iter().enumerate() {
        write(RECORDS + 4 * ((number + 2) % read(3)) + field as u64, what);
    }
    // The memory of two pages of the process's own goes back.
    for (field, what) in [0, 2, at, 1 << 12 | (at / PAGE) << 32]
        .into_iter()
        .enumerate()
    {
        write(RECORDS + 4 * ((number + 3) % read(3)) + field as u64, what);
    }
    assert!(kernel.drops_applied());
    write(0, number + 4);
    write(4, number + 4);
    write(5, number + 4);

    assert_eq!(
        (kernel.written(), kernel.room()),
        (5, kernel.capacity() - 5)
    );
    assert!(!kernel.drops_applied());
    assert!(kernel.push(change(2)));
    let own = Change::MapOwn {
        guest,
        pages: 1,
        at,
        own: at,
        access: Access::READ_WRITE,
    };
    let read_only = Change::ReadOnly { guest, pages: 2 };
    let nothing = Change::Unmap { guest, pages: 1 };
    let dropped = Change::Drop {
        pages: 2,
        at,
        own: at,
    };
    assert_eq!(
        process.take(),
        [change(1), own, read_only, nothing, dropped, change(2)]
    );
    assert!(kernel.applied_since(6) && kernel.drops_applied());

    // The lock and what is beside it are the two halves of the third word.
    // SAFETY: the queue's page is there.
    unsafe {
        (*Changes::turn(pool.address(0))).store(7, std::sync::atomic::Ordering::Relaxed);
        Changes::open(pool.address(0), Opens::ByPage);
    }
    assert_eq!(read(2), 7 | 1 << 32);
    assert_eq!(kernel.written(), 6);
}

/// The kernel's side reaches the memory a change gives back only once the process has applied
/// the change, not when it has read it.
#[test]
fn fr44_changes_count_as_applied_once_the_process_is_done_with_them() {
    let pool = Arc::new(Pool::create(4 * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    let queue = Changes::new(pool, 0, 1);
    for number in 0..3 {
        assert!(queue.push(change(number)));
    }
    assert_eq!((queue.written(), queue.applied()), (3, 0));
    let applied = queue.apply(|taken| {
        assert_eq!(taken.len(), 3);
        // Read, and not applied yet.
        queue.applied()
    });
    assert_eq!(applied, 0);
    assert_eq!(queue.applied(), 3);
    assert_eq!(queue.apply(|taken| taken.len()), 0);
}

/// A thread of the process need not wait for the lock once the changes hold for it, and the kernel's side
/// hears nothing of that: what went may be in use until the changes are applied.
#[test]
fn nfr1_changes_hold_for_who_begins_to_run_before_the_kernel_counts_them_as_applied() {
    let pool = Arc::new(Pool::create(16 * PAGE).unwrap());
    pool.commit(4 * PAGE, PAGE).unwrap();
    let kernel = Changes::new(pool.clone(), 4 * PAGE, 1);
    let process = Changes::new(Arc::new(opened(&pool)), 4 * PAGE, 1);
    assert!(process.hold(), "there are none");
    assert!(kernel.push(change(1)));
    assert!(!process.hold());
    process.apply_after(|taken, asked| {
        assert_eq!(taken.count(), 1);
        assert!(!process.hold(), "they are read, and hold for nobody");
        asked();
        assert!(process.hold());
        assert_eq!(kernel.applied(), 0);
        // One that comes meanwhile is not among them.
        assert!(kernel.push(change(2)));
        assert!(!process.hold());
    });
    assert_eq!(kernel.applied(), 1);
    assert!(!process.hold());
    assert_eq!(process.take(), [change(2)]);
    assert!(process.hold());
    // The next program's queue has none, however many the pages counted.
    assert!(Changes::new(pool, 4 * PAGE, 1).hold());

    // A piece there is no room to name is named by the next thread that comes by.
    while process.tell_idle(0) {}
    assert!(!process.hold());
    // There is nothing to apply for it, so a thread that did would go on as it was.
    assert!(!process.behind());
    assert!(kernel.push(change(3)));
    assert!(process.behind());
    while kernel.idle().is_some() {}
    process.apply(|taken| assert_eq!(taken.count(), 1));
    assert!(process.tell_idle(0));
    assert!(process.hold());
}

/// What the kernel's code attached by itself is there already: no thread waits for the process to hear of it,
/// and the process hears of it in its turn, before anything that came later.
#[test]
fn nfr4_nobody_waits_for_what_is_only_to_be_noted() {
    let pool = Arc::new(Pool::create(4 * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    let queue = Changes::new(pool, 0, 1);
    let noted = |page: u64| Change::Noted {
        guest: page * PAGE,
        pages: 1,
        at: page * PAGE,
        own: page * PAGE,
        access: Access::READ_WRITE,
    };
    let whole = Change::Whole {
        guest: 7 * PAGE,
        at: 7 * PAGE,
        own: 7 * PAGE,
        filled: false,
    };
    assert!(queue.push(whole));
    assert!(!queue.hold() && queue.behind());
    assert_eq!(queue.take(), [whole]);

    assert!(queue.push(noted(8)) && queue.push(noted(9)));
    assert!(queue.hold() && !queue.behind());
    assert_eq!((queue.written(), queue.applied()), (3, 1));
    let gone = Change::Unmap {
        guest: 8 * PAGE,
        pages: 1,
    };
    assert!(queue.push(gone));
    assert!(!queue.hold() && queue.behind());
    assert_eq!(queue.take(), [noted(8), noted(9), gone]);
    assert!(queue.hold() && queue.applied_since(4));
}

/// Another view of `pool` in this process, as a guest process has it: given each piece of it
/// that is committed now, through a handle of its own.
fn opened(pool: &dsx_memory::Pool) -> dsx_memory::Pool {
    use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let there = dsx_memory::Pool::open(pool.len()).unwrap();
    for at in (0..pool.len()).step_by(dsx_memory::VIEW as usize) {
        let Some((handle, _)) = pool.piece(at) else {
            continue;
        };
        let mut own: HANDLE = std::ptr::null_mut();
        // SAFETY: a second handle of this process to the same piece.
        let done = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle as HANDLE,
                GetCurrentProcess(),
                &mut own,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        assert_ne!(done, 0);
        // SAFETY: the handle was made above for this view alone.
        unsafe { there.give(at, own as usize) }.unwrap();
    }
    there
}
