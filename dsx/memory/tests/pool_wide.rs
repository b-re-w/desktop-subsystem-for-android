//! What only the kernel uses comes to another process in pieces of 2 MiB, each with one view.
#![cfg(windows)]

use dsx_memory::peer::Right;
use dsx_memory::{
    Access, AddressSpace, Attach, Change, Changes, Lent, Memory, Peer, Pool, Window, PAGE, VIEW,
    WIDE,
};
use std::cell::RefCell;
use std::os::windows::io::{BorrowedHandle, RawHandle};
use std::sync::Arc;
use windows_sys::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_MAPPED};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// This process, which is its own peer here.
fn peer() -> Peer {
    // SAFETY: the pseudo handle of this process is always there.
    let own = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess() as RawHandle) };
    Peer::of(&own).unwrap()
}

/// A handle for the piece of `pool` at `at`, as a guest process is given one.
fn handle(pool: &Pool, at: u64) -> usize {
    let (handle, _) = pool.piece(at).expect("there is a piece");
    peer().give_piece(handle, Right::MapWrite).unwrap()
}

fn give(pool: &Pool, there: &Pool, at: u64) {
    // SAFETY: the handle is made for this view alone.
    unsafe { there.give(at, handle(pool, at)) }.unwrap();
}

/// How many views `there` has.
fn views(there: &Pool) -> usize {
    let mut bases: Vec<usize> = (0..there.len() / VIEW)
        .filter_map(|part| {
            // SAFETY: zeros are a value of the type, and the call fills it.
            let mut about: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of_val(&about);
            // SAFETY: the address is only asked about.
            let told = unsafe { VirtualQuery(there.address(part * VIEW).cast(), &mut about, size) };
            (told != 0 && about.Type == MEM_MAPPED).then_some(about.AllocationBase as usize)
        })
        .collect();
    bases.dedup();
    bases.len()
}

/// How many pages of the part at `at` this process holds in `pool`.
fn held(pool: &Pool, at: u64) -> usize {
    let mut held = [0; (VIEW / PAGE) as usize];
    pool.pages_held(at, &mut held);
    held.iter().filter(|&&page| page != 0).count()
}

fn byte(pool: &Pool, at: u64) -> u8 {
    let mut byte = [0];
    pool.read(at, &mut byte).unwrap();
    byte[0]
}

#[test]
fn x_nfr5_a_wide_piece_is_one_view_and_its_parts_are_committed_as_they_are_used() {
    let pool = Pool::create(3 * WIDE).unwrap();
    assert!(pool.commit_wide(WIDE + 5 * VIEW).unwrap());
    assert!(pool.commit_wide(WIDE).unwrap(), "it is there");
    assert_eq!(pool.wide_ones(), (1, 0), "nothing is set aside for it yet");
    assert_eq!(pool.start_of(WIDE + 7 * VIEW + PAGE), WIDE);
    assert_eq!(pool.piece_len(WIDE), WIDE);

    pool.commit(WIDE + 3 * VIEW, PAGE).unwrap();
    pool.write(WIDE + 3 * VIEW, &[3]).unwrap();
    assert_eq!(pool.wide_ones(), (1, VIEW));
    assert_eq!(pool.committed(), VIEW);

    let there = Pool::open(pool.len()).unwrap();
    give(&pool, &there, WIDE);
    assert_eq!(views(&there), 1);
    assert_eq!(there.start_of(WIDE + 9 * VIEW), WIDE);
    assert_eq!(there.piece_len(WIDE), WIDE);
    assert!(there.has_given(WIDE + 31 * VIEW) && !there.has_given(2 * WIDE));
    assert_eq!(byte(&there, WIDE + 3 * VIEW), 3);

    // What is committed later is there without another word, and written there it is the pool's.
    pool.commit(2 * WIDE - VIEW, VIEW).unwrap();
    there.write(2 * WIDE - 1, &[4]).unwrap();
    assert_eq!(byte(&pool, 2 * WIDE - 1), 4);
    assert_eq!(pool.wide_ones(), (1, 2 * VIEW));

    // Small ones beside it come and go without it.
    for at in [WIDE - VIEW, 2 * WIDE] {
        pool.commit(at, VIEW).unwrap();
        give(&pool, &there, at);
    }
    assert_eq!(views(&there), 3);
    there.take(WIDE + 8 * VIEW).unwrap();
    assert_eq!(views(&there), 2);
    assert!(!there.has_given(WIDE + 3 * VIEW));
    give(&pool, &there, WIDE);
    assert_eq!(byte(&there, WIDE + 3 * VIEW), 3);
}

#[test]
fn x_nfr5_what_is_free_in_a_wide_piece_goes_back_and_its_promise_with_the_last_of_it() {
    let pool = Pool::create(2 * WIDE).unwrap();
    assert!(pool.commit_wide(0).unwrap());
    pool.commit(0, 3 * VIEW).unwrap();
    let there = Pool::open(pool.len()).unwrap();
    give(&pool, &there, 0);
    for page in 0..3 * VIEW / PAGE {
        pool.write(page * PAGE, &[7]).unwrap();
        byte(&there, page * PAGE);
    }
    let made = pool.piece(0).unwrap().1;

    // The process that has it lets go of what is free first.
    let free = pool.stays_wide(VIEW, VIEW);
    assert_eq!(free, [(VIEW, VIEW)]);
    peer().rest(there.address(VIEW) as u64, VIEW);
    assert!(pool.give_back(VIEW, VIEW).unwrap().is_empty());
    assert_eq!((held(&pool, VIEW), held(&there, VIEW)), (0, 0));
    assert_eq!((held(&pool, 0), held(&there, 2 * VIEW)), (16, 16));
    assert_eq!(byte(&there, 2 * VIEW), 7);
    assert_eq!(pool.wide_ones(), (1, 3 * VIEW), "the promise stays");
    // The kernel uses it again with no word to the host.
    pool.write(VIEW, &[8]).unwrap();
    assert_eq!(byte(&there, VIEW), 8);

    // One call that tells of all of it, and of more, ends it. What stays is asked about by itself.
    assert!(pool.stays_wide(0, 2 * WIDE).is_empty());
    assert_eq!(pool.give_back(0, 2 * WIDE).unwrap(), [(0, made)]);
    assert_eq!((pool.wide_ones(), pool.committed()), ((0, 0), 0));
    assert_eq!(pool.piece(0), None);

    // Small ones can be there then, also where the process still has the old one.
    pool.commit(VIEW, VIEW).unwrap();
    assert_eq!(byte(&pool, VIEW), 0);
    pool.write(VIEW, &[9]).unwrap();
    give(&pool, &there, VIEW);
    assert_eq!(byte(&there, VIEW), 9);
    assert_eq!(views(&there), 1);
}

#[test]
fn x_nfr5_a_process_lets_go_of_a_wide_piece_that_is_there_in_part() {
    let pool = Pool::create(WIDE).unwrap();
    assert!(pool.commit_wide(0).unwrap());
    let there = Pool::open(pool.len()).unwrap();
    give(&pool, &there, 0);
    let parts = [0, 2 * VIEW, 5 * VIEW];
    for at in parts {
        pool.commit(at, VIEW).unwrap();
        byte(&there, at);
        assert_eq!(held(&there, at), 1);
    }
    peer().rest(there.address(0) as u64, WIDE);
    assert_eq!(parts.map(|at| held(&there, at)), [0; 3]);
    byte(&there, 0);
}

#[test]
fn x_nfr5_a_wide_piece_is_the_kernels_alone() {
    let pool = Pool::create(2 * WIDE + VIEW).unwrap();
    pool.commit(WIDE + 4 * VIEW, PAGE).unwrap();
    assert!(!pool.commit_wide(WIDE).unwrap(), "a part has its own piece");
    assert!(!pool.commit_wide(2 * WIDE).unwrap(), "the pool ends");
    assert!(pool.commit_wide(0).unwrap());
    pool.commit(0, 2 * VIEW).unwrap();
    // A program of the host would have all of it.
    assert!(pool.reserve(VIEW, VIEW).is_err());
    assert!(Lent::new(&pool, 0x1000, &[VIEW]).is_err());
    assert!(pool.retire(VIEW, VIEW).is_err());
    assert_eq!(pool.wide_ones(), (1, 2 * VIEW));
    assert!(Lent::new(&pool, 0x1000, &[WIDE + 4 * VIEW]).is_ok());
    let there = Pool::open(pool.len()).unwrap();
    assert!(there.commit_wide(WIDE).is_err(), "only the maker makes any");
}

/// Where a program comes to have pages of one, every process lets go of all of it and is given parts of it: the
/// same memory as before.
#[test]
fn x_nfr5_a_wide_piece_that_a_program_has_pages_of_is_given_by_its_parts() {
    let pool = Pool::create(2 * WIDE).unwrap();
    assert!(pool.commit_wide(WIDE).unwrap());
    pool.commit(WIDE, 4 * VIEW).unwrap();
    pool.write(WIDE + 3 * VIEW + 5, &[5]).unwrap();
    let there = Pool::open(pool.len()).unwrap();
    give(&pool, &there, WIDE);
    let made = pool.piece(WIDE).unwrap().1;

    assert!(pool.narrow(0, WIDE).0.is_empty());
    assert_eq!(pool.narrow(WIDE + 9 * VIEW, PAGE).0, [(WIDE, made)]);
    assert!(pool.narrow(0, 2 * WIDE).0.is_empty(), "it is so already");
    there.take(WIDE).unwrap();
    let parts_made = pool.piece(WIDE).unwrap().1;
    assert_ne!(parts_made, made, "a part is not taken for the whole");
    let made = parts_made;
    let part = WIDE + 3 * VIEW;
    assert_eq!(
        (pool.start_of(part + 1), pool.piece_len(part)),
        (part, VIEW)
    );
    give(&pool, &there, part);
    assert!(there.has_given(part) && !there.has_given(part - VIEW));
    assert_eq!((views(&there), byte(&there, part + 5)), (1, 5));
    // Nothing of it is lent to a program of the host this way either: the handle would be of all of it.
    assert!(Lent::new(&pool, 0x1000, &[part]).is_err());
    assert!(pool.reserve(part, VIEW).is_err());

    // A part that is free goes from whoever has it, and is the kernel's again with no word to the host.
    assert_eq!(pool.stays_wide(part, 2 * VIEW).len(), 2);
    peer().rest(there.address(part) as u64, VIEW);
    assert_eq!(pool.give_back(part, VIEW).unwrap(), [(part, made)]);
    there.take(part).unwrap();
    assert_eq!(pool.wide_ones(), (1, 4 * VIEW));
    pool.write(part, &[6]).unwrap();
    give(&pool, &there, part);
    assert_eq!(byte(&there, part), 6);

    // The four that were ready go, and the next piece there is another.
    let gone = pool.give_back(WIDE, WIDE).unwrap();
    let all: Vec<_> = (0..4).map(|at| (WIDE + at * VIEW, made)).collect();
    assert_eq!(gone, all);
    assert_eq!(pool.wide_ones(), (0, 0));
    assert!(pool.commit_wide(WIDE).unwrap());
    assert_eq!(pool.piece_len(WIDE), WIDE);
}

/// A process reads its queue at any moment, so what that is in is never taken from it.
#[test]
fn x_nfr5_a_wide_piece_with_a_queue_in_it_stays_whole_until_the_queue_goes() {
    let pool = Arc::new(Pool::create(WIDE).unwrap());
    assert!(pool.commit_wide(0).unwrap());
    pool.commit(5 * VIEW, VIEW).unwrap();
    let queue = Changes::new(pool.clone(), 5 * VIEW, 1);
    let made = pool.piece(0).unwrap().1;
    assert_eq!(pool.narrow(0, PAGE), (Vec::new(), vec![0]));
    assert_eq!(pool.narrow(0, PAGE), (Vec::new(), Vec::new()), "said once");
    assert!(pool.narrow_due().is_empty());
    assert_eq!(pool.piece_len(0), WIDE);
    drop(queue);
    assert_eq!(pool.narrow_due(), [(0, made)]);
    assert_eq!(pool.piece_len(0), VIEW);
    assert!(pool.narrow_due().is_empty());
}

/// The kernel shows pages that are not side by side at addresses that are, and tells two pages of one piece
/// apart wherever they are in it.
#[test]
fn x_nfr5_a_window_shows_each_page_of_a_wide_piece() {
    let pool = Pool::create(WIDE).unwrap();
    assert!(pool.commit_wide(0).unwrap());
    pool.commit(0, WIDE).unwrap();
    let window = Window::reserve(VIEW).unwrap();
    for part in 0..WIDE / VIEW {
        let at = part * VIEW + 3 * PAGE;
        pool.write(at, &[part as u8 + 1]).unwrap();
        window.show(0, &pool, at, PAGE, Access::READ).unwrap();
        // SAFETY: the page is shown, and nothing writes there now.
        let shown = unsafe { window.address().read_volatile() };
        assert_eq!(shown, part as u8 + 1);
    }
}

/// A compartment that writes down what it is to let go of.
#[derive(Default)]
struct Released(RefCell<Vec<(usize, u64)>>);

impl Attach for Released {
    type Error = std::io::Error;

    unsafe fn attach(&self, _: u64, _: Memory, _: u64, _: u64, _: Access) -> std::io::Result<()> {
        Ok(())
    }

    fn detach(&self, _guest: u64, _len: u64) -> std::io::Result<()> {
        Ok(())
    }

    fn settle(&self) -> std::io::Result<()> {
        Ok(())
    }

    fn release(&self, memory: Memory) -> std::io::Result<()> {
        self.0.borrow_mut().push((memory.base as usize, memory.len));
        Ok(())
    }
}

/// A process is given one and lets go of it through its queue, and the compartment of all of it at once.
/// Where a page of one came to a program all the same, the piece does not stay for the next program.
#[test]
fn x_nfr5_a_process_takes_a_wide_piece_from_its_queue_and_lets_go_of_all_of_it() {
    let pool = Pool::create(2 * WIDE).unwrap();
    let there = Arc::new(Pool::open(pool.len()).unwrap());
    let compartment = Released::default();
    let mut space = AddressSpace::new(there.clone());
    let gives = |at: u64| {
        assert!(pool.commit_wide(at).unwrap());
        pool.commit(at + 6 * VIEW, VIEW).unwrap();
        Change::Give {
            at,
            handle: handle(&pool, at) as u64,
            stays: true,
            there: 0,
        }
    };
    space.apply(&compartment, [gives(0), gives(WIDE)]).unwrap();
    assert_eq!(views(&there), 2);
    let all = |at: u64| (there.address(at) as usize, WIDE);
    space
        .apply(&compartment, [Change::Take { at: WIDE }])
        .unwrap();
    assert_eq!(*compartment.0.borrow(), [all(WIDE)]);
    assert_eq!(views(&there), 1);

    let map = Change::Map {
        guest: 0x40_0000,
        pages: 1,
        at: 6 * VIEW + PAGE,
        access: Access::READ_WRITE,
    };
    space.apply(&compartment, [map]).unwrap();
    assert_eq!(space.empty(&compartment, &[]).unwrap(), [0]);
    assert_eq!(views(&there), 0);
}
