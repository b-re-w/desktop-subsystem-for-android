//! The pages of a process that live in its own memory: where they are, what is in them when
//! they move into the pool, and that the host has them back.
#![cfg(windows)]

use dsx_memory::{Access, AddressSpace, Attach, Change, Pool, PAGE};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Error, Result};
use std::sync::Arc;

const AT: u64 = 0x40_0000;
const PAGES: u64 = 64;

/// A compartment that has, for each page of the guest, the host memory behind it.
#[derive(Default)]
struct Pages(RefCell<BTreeMap<u64, (usize, Access)>>);

impl Attach for Pages {
    type Error = Error;

    unsafe fn attach(&self, guest: u64, memory: *mut u8, len: usize, access: Access) -> Result<()> {
        for at in (0..len as u64).step_by(PAGE as usize) {
            let there = (memory as usize + at as usize, access);
            assert_eq!(self.0.borrow_mut().insert(guest + at, there), None);
        }
        Ok(())
    }

    fn detach(&self, guest: u64, len: usize) -> Result<()> {
        for at in (0..len as u64).step_by(PAGE as usize) {
            assert!(self.0.borrow_mut().remove(&(guest + at)).is_some());
        }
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
        access,
    }
}

#[test]
fn fr44_a_page_of_its_own_is_the_processs_memory_and_not_the_pools() {
    let (pool, mut space, code) = space();
    space
        .apply(&code, &[own(AT, 2, 5, Access::READ_WRITE)])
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
    space.apply(&code, &[away]).unwrap();
    let back = own(AT + 8 * PAGE, 1, 6, Access::READ);
    space.apply(&code, &[back]).unwrap();
    assert_eq!(code.read(AT + 8 * PAGE + 9), 7);
}

#[test]
fn fr44_a_page_brought_into_the_pool_keeps_its_bytes_where_the_code_has_it() {
    let (pool, mut space, code) = space();
    space
        .apply(&code, &[own(AT, 4, 5, Access::READ_WRITE)])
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
        },
    ];
    space.apply(&code, &changes).unwrap();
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
            },
        ]
        .as_slice(),
        &[],
    ] {
        space
            .apply(&code, &[own(AT, 1, 5, Access::READ_WRITE)])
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
    space.apply(&code, &[own(AT, 1, 5, Access::READ)]).unwrap();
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
    };
    assert!(space.apply(&code, &[bring]).is_err());
    let mut there = [0];
    pool.read(5 * PAGE, &mut there).unwrap();
    assert_eq!(there, [7]);
}
