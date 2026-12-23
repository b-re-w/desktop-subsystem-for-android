//! The pages of a process that live in its own memory: where they are, what is in them when
//! they move into the pool, and that the host has them back.
#![cfg(windows)]

use dsx_memory::{Access, AddressSpace, Attach, Change, Memory, Pool, PAGE};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::{Error, Result};
use std::sync::Arc;

const AT: u64 = 0x40_0000;
const PAGES: u64 = 64;

/// A compartment that has, for each page of the guest, the host memory behind it. A thread still
/// knows its way to what was taken away, by the address it had, until it is told to forget.
#[derive(Default)]
struct Pages(
    RefCell<BTreeMap<u64, (usize, Access)>>,
    RefCell<Vec<usize>>,
    Cell<u32>,
);

impl Attach for Pages {
    type Error = Error;

    unsafe fn attach(
        &self,
        guest: u64,
        memory: Memory,
        at: u64,
        len: u64,
        access: Access,
    ) -> Result<()> {
        assert!(at + len <= memory.len);
        for page in (0..len).step_by(PAGE as usize) {
            let there = (memory.base as usize + (at + page) as usize, access);
            assert!(
                !self.1.borrow().contains(&there.0),
                "a thread still knows the way to what was here before"
            );
            if let Some((was, _)) = self.0.borrow_mut().insert(guest + page, there) {
                self.1.borrow_mut().push(was);
            }
        }
        Ok(())
    }

    fn detach(&self, guest: u64, len: u64) -> Result<()> {
        for at in (0..len).step_by(PAGE as usize) {
            let (was, _) = self.0.borrow_mut().remove(&(guest + at)).unwrap();
            self.1.borrow_mut().push(was);
        }
        Ok(())
    }

    fn settle(&self) -> Result<()> {
        self.1.borrow_mut().clear();
        self.2.set(self.2.get() + 1);
        Ok(())
    }

    fn release(&self, _memory: Memory) -> Result<()> {
        Ok(())
    }
}

impl Pages {
    fn byte(&self, guest: u64) -> *mut u8 {
        (self.0.borrow()[&(guest - guest % PAGE)].0 + (guest % PAGE) as usize) as *mut u8
    }

    fn write(&self, guest: u64, byte: u8) {
        // SAFETY: the page is attached, so its memory is there.
        unsafe { self.byte(guest).write_volatile(byte) }
    }

    fn read(&self, guest: u64) -> u8 {
        // SAFETY: as in `write`.
        unsafe { self.byte(guest).read_volatile() }
    }

    fn is_pool(&self, pool: &Pool, guest: u64) -> bool {
        let base = pool.address(0) as usize;
        (base..base + pool.len() as usize).contains(&(self.byte(guest) as usize))
    }
}

fn space() -> (Arc<Pool>, AddressSpace, Pages) {
    let pool = Arc::new(Pool::create(PAGES * PAGE).unwrap());
    pool.commit(0, pool.len()).unwrap();
    (pool.clone(), AddressSpace::new(pool), Pages::default())
}

fn own(guest: u64, pages: u64, at: u64, access: Access) -> Change {
    Change::MapOwn {
        guest,
        pages,
        at: at * PAGE,
        own: at * PAGE,
        access,
    }
}

#[test]
fn fr44_a_page_of_its_own_is_the_processs_memory_and_not_the_pools() {
    let (pool, mut space, code) = space();
    space
        .apply(&code, [own(AT, 2, 5, Access::READ_WRITE)])
        .unwrap();
    assert!(!code.is_pool(&pool, AT) && !code.is_pool(&pool, AT + PAGE));
    assert_eq!(code.read(AT + PAGE + 9), 0, "a new page is zeros");
    code.write(AT + PAGE + 9, 7);
    let mut there = [1];
    pool.read(6 * PAGE + 9, &mut there).unwrap();
    assert_eq!(there, [0], "the pool's page is not touched");

    // Taken away to see whether it is used, put back read-only, and moved: the same bytes.
    let away = Change::Unmap {
        guest: AT + PAGE,
        pages: 1,
    };
    space.apply(&code, [away]).unwrap();
    let back = own(AT + 8 * PAGE, 1, 6, Access::READ);
    space.apply(&code, [back]).unwrap();
    assert_eq!(code.read(AT + 8 * PAGE + 9), 7);
}

#[test]
fn fr44_a_page_brought_into_the_pool_keeps_its_bytes_where_the_code_has_it() {
    let (pool, mut space, code) = space();
    space
        .apply(&code, [own(AT, 4, 5, Access::READ_WRITE)])
        .unwrap();
    for page in 0..4 {
        code.write(AT + page * PAGE, 10 + page as u8);
    }
    // The last of the three is not attached just then.
    let changes = [
        Change::Unmap {
            guest: AT + 3 * PAGE,
            pages: 1,
        },
        Change::Bring {
            guest: AT + PAGE,
            pages: 3,
            at: 6 * PAGE,
            own: 6 * PAGE,
        },
    ];
    space.apply(&code, changes).unwrap();
    let mut there = [0];
    for page in 1..4 {
        pool.read((5 + page) * PAGE, &mut there).unwrap();
        assert_eq!(there, [10 + page as u8]);
    }
    assert!(!code.is_pool(&pool, AT), "its neighbour stays its own");
    assert!(code.is_pool(&pool, AT + PAGE) && code.is_pool(&pool, AT + 2 * PAGE));
    assert_eq!(space.lookup(AT + 3 * PAGE), None);
    assert_eq!(
        space.lookup(AT + PAGE),
        Some((6 * PAGE, Access::READ_WRITE))
    );
    // Both see what the other writes from here on.
    code.write(AT + PAGE, 99);
    pool.read(6 * PAGE, &mut there).unwrap();
    assert_eq!(there, [99]);
}

#[test]
fn fr44_a_dropped_page_is_the_hosts_again_and_comes_back_as_zeros() {
    let (_pool, mut space, code) = space();
    for changes in [
        [
            Change::Unmap {
                guest: AT,
                pages: 1,
            },
            Change::Drop {
                pages: 1,
                at: 5 * PAGE,
                own: 5 * PAGE,
            },
        ]
        .as_slice(),
        &[],
    ] {
        space
            .apply(&code, [own(AT, 1, 5, Access::READ_WRITE)])
            .unwrap();
        assert_eq!(code.read(AT), 0);
        code.write(AT, 7);
        if changes.is_empty() {
            // The process runs another program: nothing of the first is left to it.
            space.clear(&code).unwrap();
        } else {
            space.apply(&code, changes).unwrap();
        }
    }
    space.apply(&code, [own(AT, 1, 5, Access::READ)]).unwrap();
    assert_eq!(code.read(AT), 0);
}

#[test]
fn fr44_a_process_that_has_no_pages_of_its_own_brings_none() {
    let (pool, mut space, code) = space();
    pool.write(5 * PAGE, &[7]).unwrap();
    let bring = Change::Bring {
        guest: AT,
        pages: 1,
        at: 5 * PAGE,
        own: 5 * PAGE,
    };
    assert!(space.apply(&code, [bring]).is_err());
    let mut there = [0];
    pool.read(5 * PAGE, &mut there).unwrap();
    assert_eq!(there, [7]);
}

#[test]
fn fr48_a_page_is_there_again_only_once_no_thread_knows_the_one_before() {
    let (_pool, mut space, code) = space();
    let unmap = |pages| Change::Unmap { guest: AT, pages };
    let drop = |pages| Change::Drop {
        pages,
        at: 5 * PAGE,
        own: 5 * PAGE,
    };
    space
        .apply(&code, [own(AT, 8, 5, Access::READ_WRITE)])
        .unwrap();
    // All in one go: the new page is at the place in the host that the first one had.
    let before = code.2.get();
    let again = own(AT + 20 * PAGE, 1, 5, Access::READ_WRITE);
    space.apply(&code, [unmap(1), drop(1), again]).unwrap();
    assert_eq!(code.2.get() - before, 2);
    // Telling the threads is dear while they run: many changes are told once.
    let before = code.2.get();
    let changes: Vec<Change> = (1..8)
        .map(|page| Change::Unmap {
            guest: AT + page * PAGE,
            pages: 1,
        })
        .collect();
    space.apply(&code, changes).unwrap();
    assert_eq!(code.2.get() - before, 1);
}

/// A page of the pool that the process alone uses goes into its own memory once the kernel is
/// done with it, with what is in it, and is attached from there where it was.
#[test]
fn fr44_a_page_the_kernel_is_done_with_goes_home_with_its_bytes() {
    let (pool, mut space, code) = space();
    let map = Change::Map {
        guest: AT,
        pages: 2,
        at: 5 * PAGE,
        access: Access::READ_WRITE,
    };
    space.apply(&code, [map]).unwrap();
    code.write(AT + PAGE + 3, 42);
    code.write(AT + 3, 41);
    let home = Change::Home {
        guest: AT + PAGE,
        pages: 1,
        at: 6 * PAGE,
        own: 6 * PAGE,
    };
    space.apply(&code, [home]).unwrap();
    assert!(code.is_pool(&pool, AT), "its neighbour stays in the pool");
    assert!(!code.is_pool(&pool, AT + PAGE), "its own memory now");
    assert_eq!(code.read(AT + PAGE + 3), 42);
    assert_eq!(
        space.lookup(AT + PAGE),
        Some((6 * PAGE, Access::READ_WRITE))
    );
    code.write(AT + PAGE + 3, 43);
    let mut there = [0];
    pool.read(6 * PAGE + 3, &mut there).unwrap();
    assert_eq!(there, [42], "the pool's page is not used any more");

    // Brought back, it has what the process wrote.
    let bring = Change::Bring {
        guest: AT + PAGE,
        pages: 1,
        at: 6 * PAGE,
        own: 6 * PAGE,
    };
    space.apply(&code, [bring]).unwrap();
    pool.read(6 * PAGE + 3, &mut there).unwrap();
    assert_eq!(there, [43]);
}
