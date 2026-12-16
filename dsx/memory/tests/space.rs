//! An address space turns the kernel's changes into what a compartment attaches, and a pool
//! is the same memory in every view.
#![cfg(windows)]

use dsx_memory::{Access, AddressSpace, Attach, Change, Memory, Pool, PAGE};
use std::cell::RefCell;
use std::sync::Arc;

const AT: u64 = 0x40_0000;

/// A compartment that only writes down what it is asked to do.
#[derive(Default)]
struct Recorder {
    pool_base: usize,
    calls: RefCell<Vec<String>>,
}

impl Attach for Recorder {
    type Error = std::io::Error;

    unsafe fn attach(
        &self,
        guest: u64,
        memory: Memory,
        at: u64,
        len: u64,
        access: Access,
    ) -> std::io::Result<()> {
        let kind = match (access.write, access.execute) {
            (true, _) => "rw",
            (false, true) => "rx",
            (false, false) => "r",
        };
        self.calls.borrow_mut().push(format!(
            "attach {:#x}+{} pool {} {kind}",
            guest,
            len / PAGE,
            ((memory.base as usize - self.pool_base) as u64 + at) / PAGE
        ));
        Ok(())
    }

    fn detach(&self, guest: u64, len: u64) -> std::io::Result<()> {
        self.calls
            .borrow_mut()
            .push(format!("detach {:#x}+{}", guest, len / PAGE));
        Ok(())
    }

    fn settle(&self) -> std::io::Result<()> {
        Ok(())
    }

    fn release(&self, _memory: Memory) -> std::io::Result<()> {
        Ok(())
    }
}

fn space() -> (AddressSpace, Recorder) {
    let pool = Arc::new(Pool::create(64 * PAGE).unwrap());
    let recorder = Recorder {
        pool_base: pool.address(0) as usize,
        ..Recorder::default()
    };
    (AddressSpace::new(pool), recorder)
}

fn map(guest: u64, pages: u64, at: u64, access: Access) -> Change {
    Change::Map {
        guest,
        pages,
        at: at * PAGE,
        access,
    }
}

#[test]
fn fr48_a_mapping_attaches_the_pool_pages_at_the_guest_address_in_one_call() {
    let (mut space, compartment) = space();
    space
        .apply(&compartment, &[map(AT, 8, 3, Access::READ_WRITE)])
        .unwrap();
    assert_eq!(*compartment.calls.borrow(), ["attach 0x400000+8 pool 3 rw"]);
    assert_eq!(space.pages(), 8);
    assert_eq!(
        space.lookup(AT + 5 * PAGE + 17),
        Some((8 * PAGE, Access::READ_WRITE))
    );
    assert_eq!(space.lookup(AT + 8 * PAGE), None);
    assert_eq!(space.lookup(AT - 1), None);
}

#[test]
fn fr48_a_private_copy_of_one_shared_page_leaves_its_neighbours_shared() {
    let (mut space, compartment) = space();
    // After a fork: eight pages shared with the other process, read-only.
    space
        .apply(&compartment, &[map(AT, 8, 0, Access::READ)])
        .unwrap();
    compartment.calls.borrow_mut().clear();
    // A write to the third page: the kernel gives this process its own copy, pool page 20.
    space
        .apply(
            &compartment,
            &[map(AT + 2 * PAGE, 1, 20, Access::READ_WRITE)],
        )
        .unwrap();
    assert_eq!(
        *compartment.calls.borrow(),
        ["attach 0x402000+1 pool 20 rw"],
        "the copy takes the shared page's place in one step, and the neighbours are not touched"
    );
    assert_eq!(space.lookup(AT + PAGE), Some((PAGE, Access::READ)));
    assert_eq!(
        space.lookup(AT + 2 * PAGE),
        Some((20 * PAGE, Access::READ_WRITE))
    );
    assert_eq!(space.lookup(AT + 3 * PAGE), Some((3 * PAGE, Access::READ)));
    assert_eq!(space.pages(), 8);
}

#[test]
fn fr48_pages_that_are_attached_as_the_kernel_wants_them_are_left_alone() {
    let (mut space, compartment) = space();
    space
        .apply(&compartment, &[map(AT, 8, 0, Access::READ_WRITE)])
        .unwrap();
    compartment.calls.borrow_mut().clear();
    // The kernel tells of the same pages again, whole, in part, and with one page behind them.
    let again = [
        map(AT, 8, 0, Access::READ_WRITE),
        map(AT + 3 * PAGE, 2, 3, Access::READ_WRITE),
        map(AT + 6 * PAGE, 3, 6, Access::READ_WRITE),
    ];
    space.apply(&compartment, &again).unwrap();
    assert_eq!(
        *compartment.calls.borrow(),
        ["attach 0x408000+1 pool 8 rw"],
        "only the page that was not there is attached"
    );
    assert_eq!(space.pages(), 9);
    compartment.calls.borrow_mut().clear();
    // Another page in the middle, then the whole range as it was: that page alone changes.
    space
        .apply(
            &compartment,
            &[
                map(AT + 2 * PAGE, 1, 20, Access::READ_WRITE),
                map(AT, 8, 0, Access::READ_WRITE),
            ],
        )
        .unwrap();
    assert_eq!(
        *compartment.calls.borrow(),
        [
            "attach 0x402000+1 pool 20 rw",
            "attach 0x402000+1 pool 2 rw"
        ]
    );
    compartment.calls.borrow_mut().clear();
    // The same pages with another access are not as they were.
    space
        .apply(&compartment, &[map(AT, 2, 0, Access::READ)])
        .unwrap();
    assert_eq!(*compartment.calls.borrow(), ["attach 0x400000+2 pool 0 r"]);
    assert_eq!(
        space.lookup(AT + 2 * PAGE),
        Some((2 * PAGE, Access::READ_WRITE))
    );
}

#[test]
fn fr48_a_cleared_address_space_has_nothing_attached_and_takes_new_pages() {
    let (mut space, compartment) = space();
    space
        .apply(
            &compartment,
            &[
                map(AT, 2, 0, Access::READ),
                map(AT + 2 * PAGE, 1, 9, Access::READ_WRITE),
                map(AT + 8 * PAGE, 1, 10, Access::READ),
            ],
        )
        .unwrap();
    compartment.calls.borrow_mut().clear();
    space.clear(&compartment).unwrap();
    assert_eq!(
        *compartment.calls.borrow(),
        [
            "detach 0x400000+2",
            "detach 0x402000+1",
            "detach 0x408000+1"
        ]
    );
    assert_eq!(space.pages(), 0);
    compartment.calls.borrow_mut().clear();
    space
        .apply(&compartment, &[map(AT, 1, 0, Access::READ)])
        .unwrap();
    assert_eq!(*compartment.calls.borrow(), ["attach 0x400000+1 pool 0 r"]);
    space.clear(&compartment).unwrap();
    space.clear(&compartment).unwrap();
}

#[test]
fn fr48_an_unmapping_detaches_only_what_is_attached_and_keeps_the_rest() {
    let (mut space, compartment) = space();
    space
        .apply(
            &compartment,
            &[
                map(AT, 4, 0, Access::READ_WRITE),
                map(AT + 4 * PAGE, 4, 10, Access::READ_EXECUTE),
            ],
        )
        .unwrap();
    compartment.calls.borrow_mut().clear();
    space
        .apply(
            &compartment,
            &[Change::Unmap {
                guest: AT + 3 * PAGE,
                pages: 2,
            }],
        )
        .unwrap();
    assert_eq!(
        *compartment.calls.borrow(),
        ["detach 0x403000+1", "detach 0x404000+1"]
    );
    assert_eq!(space.pages(), 6);
    assert_eq!(space.lookup(AT + 3 * PAGE), None);
    assert_eq!(space.lookup(AT + 4 * PAGE), None);
    assert_eq!(
        space.lookup(AT + 5 * PAGE),
        Some((11 * PAGE, Access::READ_EXECUTE))
    );
    // Nothing is attached there any more, so there is nothing to detach.
    compartment.calls.borrow_mut().clear();
    space
        .apply(
            &compartment,
            &[Change::Unmap {
                guest: AT + 3 * PAGE,
                pages: 2,
            }],
        )
        .unwrap();
    assert!(compartment.calls.borrow().is_empty());
}

#[test]
fn fr48_a_pool_opened_from_its_handle_is_the_same_memory() {
    let pool = Pool::create(16 * PAGE).unwrap();
    pool.commit(2 * PAGE, PAGE).unwrap();
    pool.write(2 * PAGE + 5, b"shared").unwrap();
    // Within one process the two views cannot both own the handle, so the second is never
    // dropped.
    // SAFETY: the handle is this process's own, and `other` is leaked, so only `pool` closes
    // it.
    let other =
        std::mem::ManuallyDrop::new(unsafe { Pool::open(pool.handle(), pool.len()).unwrap() });
    let mut read = [0; 6];
    other.read(2 * PAGE + 5, &mut read).unwrap();
    assert_eq!(&read, b"shared");
    // A page committed through one view is there in the other.
    other.commit(9 * PAGE, PAGE).unwrap();
    other.write(9 * PAGE, b"later").unwrap();
    pool.copy(9 * PAGE, 2 * PAGE, 5).unwrap();
    pool.read(2 * PAGE, &mut read).unwrap();
    assert_eq!(&read, b"laters");
}

#[test]
fn fr48_a_pool_refuses_what_is_outside_it() {
    assert!(Pool::create(PAGE + 1).is_err());
    let pool = Pool::create(4 * PAGE).unwrap();
    assert!(pool.commit(3 * PAGE, 2 * PAGE).is_err());
    assert!(pool.write(4 * PAGE - 2, b"abc").is_err());
    assert!(pool.read(u64::MAX, &mut [0]).is_err());
}
