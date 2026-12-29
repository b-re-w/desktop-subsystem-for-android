//! A guest process has the addresses a host program has, however few the compartment's are, and
//! the code reaches the pages it has there and no others.
//!
//! This needs the computer's hypervisor. Where it is off, the tests say so and pass without
//! running.
#![cfg(all(windows, target_arch = "x86_64"))]

use dsx_memory::{AddressSpace, Change, Pool, PAGE};
use dsx_syscall::x86_64::{self, Reg, Value};
use dsx_syscall::{Access, Chosen, Compartment, Exit, SyscallTrap};
use std::sync::{Arc, Mutex, MutexGuard};

const ANY: Access = Access {
    read: true,
    write: true,
    execute: true,
};

/// The one compartment a process may have at a time, for the test that holds this.
fn alone() -> Option<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return None;
    }
    Some(ONE.lock().unwrap_or_else(|held| held.into_inner()))
}

fn map(guest: u64, page: u64) -> Change {
    Change::Map {
        guest,
        pages: 1,
        at: page * PAGE,
        access: ANY,
    }
}

fn pool(pages: u64) -> Arc<Pool> {
    let pool = Arc::new(Pool::create(pages * PAGE).unwrap());
    pool.commit(0, pages * PAGE).unwrap();
    pool
}

#[test]
fn fr54_code_runs_and_reaches_memory_at_both_ends_of_the_range() {
    let Some(_alone) = alone() else { return };
    let pool = pool(2);
    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool.clone());
    let (low, high) = (x86_64::USER_START, x86_64::USER_END - PAGE);
    for (code_at, data_at) in [(low, high), (high, low)] {
        // mov rdx, data_at; add qword [rdx], 1; mov rax, [rdx]; syscall
        let mut code = vec![0x48, 0xBA];
        code.extend(data_at.to_le_bytes());
        code.extend([0x48, 0x83, 0x02, 0x01, 0x48, 0x8B, 0x02, 0x0F, 0x05]);
        pool.write(0, &code).unwrap();
        pool.write(PAGE, &41u64.to_le_bytes()).unwrap();
        space
            .apply(&compartment, [map(code_at, 0), map(data_at, 1)])
            .unwrap();
        let mut thread = compartment.thread(code_at, code_at).unwrap();
        assert_eq!(thread.run().unwrap(), Exit::Syscall);
        assert_eq!(thread.get(&[Reg::Rax]).unwrap(), [42]);
    }
}

#[test]
fn fr54_a_touch_where_nothing_is_attached_says_the_process_s_address() {
    let Some(_alone) = alone() else { return };
    let pool = pool(1);
    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool.clone());
    let code_at = 0x5555_5555_4000;
    // A null pointer, the code's own region, one the process never had memory in.
    for address in [0, code_at + 64 * PAGE, 0x7F12_3456_7000] {
        // mov rdx, address; mov [rdx], rax
        let mut code = vec![0x48, 0xBA];
        code.extend(address.to_le_bytes());
        code.extend([0x48, 0x89, 0x02]);
        pool.write(0, &code).unwrap();
        space.apply(&compartment, [map(code_at, 0)]).unwrap();
        let mut thread = compartment.thread(code_at, code_at).unwrap();
        let expected = Exit::Memory {
            address: Chosen::of(address),
            write: true,
            execute: false,
        };
        assert_eq!(thread.run().unwrap(), expected);
    }
}

#[test]
fn fr54_a_process_has_memory_all_over_the_range_at_once() {
    let Some(_alone) = alone() else { return };
    // Each is in a 1 GiB of its own, and together they are more than many a processor has
    // addresses for.
    const PLACES: u64 = 4200;
    let place = |index: u64| ((index + 1) * 7) << 30;
    let pool = pool(2);
    // mov rax, [rdx]; syscall
    pool.write(0, &[0x48, 0x8B, 0x02, 0x0F, 0x05]).unwrap();
    pool.write(PAGE, &42u64.to_le_bytes()).unwrap();
    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool);
    let code_at = 0x40_0000;
    let mut changes = vec![map(code_at, 0)];
    changes.extend((0..PLACES).map(|index| map(place(index), 1)));
    space.apply(&compartment, changes).unwrap();
    let mut thread = compartment.thread(code_at, code_at).unwrap();
    for index in 0..PLACES {
        let there = Value::Word(place(index));
        thread
            .set(&[(Reg::Rdx, there), (Reg::Rip, Value::Word(code_at))])
            .unwrap();
        assert_eq!(thread.run().unwrap(), Exit::Syscall, "place {index}");
        assert_eq!(thread.get(&[Reg::Rax]).unwrap(), [42], "place {index}");
    }
}

#[test]
fn fr52_code_uses_a_page_only_as_the_kernel_says_and_never_its_neighbour_in_the_host() {
    let Some(_alone) = alone() else { return };
    let pool = pool(4);
    // mov rax, [rdx]; syscall; mov [rdx], rax; syscall; jmp rdx
    let code = [
        0x48, 0x8B, 0x02, 0x0F, 0x05, 0x48, 0x89, 0x02, 0x0F, 0x05, 0xFF, 0xE2,
    ];
    pool.write(0, &code).unwrap();
    // syscall
    pool.write(PAGE, &[0x0F, 0x05]).unwrap();
    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool.clone());
    let (code_at, data_at) = (0x40_0000, 0x60_0000);
    let mut thread = compartment.thread(code_at, code_at).unwrap();
    let mut reach = |space: &mut AddressSpace, access: Access, address: u64| {
        let data = Change::Map {
            guest: data_at,
            pages: 1,
            at: PAGE,
            access,
        };
        space.apply(&compartment, [map(code_at, 0), data]).unwrap();
        [0, 5, 10].map(|at| {
            let to = [
                (Reg::Rdx, Value::Word(address)),
                (Reg::Rip, Value::Word(code_at + at)),
            ];
            thread.set(&to).unwrap();
            match thread.run().unwrap() {
                Exit::Syscall => true,
                Exit::Memory { address: told, .. } if told == address => false,
                left => panic!("{left:?} for {address:#x} with {access:?}"),
            }
        })
    };
    let writable = reach(&mut space, Access::READ_WRITE, data_at);
    assert_eq!(writable, [true, true, false]);
    // The same thread, which wrote to the page a moment ago.
    pool.write(PAGE, &[0x0F, 0x05]).unwrap();
    let readable = reach(&mut space, Access::READ, data_at);
    assert_eq!(readable, [true, false, false]);
    let code = reach(&mut space, Access::READ_EXECUTE, data_at);
    assert_eq!(code, [true, false, true]);
    // The pool's pages beside it are in this process, and no address of the code's is theirs.
    for address in [data_at - PAGE, data_at + PAGE, 0, 1 << 30, 2 << 30] {
        assert_eq!(reach(&mut space, ANY, address), [false; 3]);
    }
}

/// Two of the process's addresses lead to one page that the host has no memory for.
#[test]
fn fr48_the_kernel_is_told_which_address_had_no_memory_behind_it() {
    let Some(_alone) = alone() else { return };
    let pages = 1024;
    let pool = Arc::new(Pool::create(pages * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    // mov rax, [rdx]; syscall; mov [rdx], rax; syscall
    let code = [0x48, 0x8B, 0x02, 0x0F, 0x05, 0x48, 0x89, 0x02, 0x0F, 0x05];
    pool.write(0, &code).unwrap();
    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool.clone());
    let (code_at, places) = (0x40_0000, [0x60_0000, 0x7F12_3456_7000]);
    let far = pages - 1;
    let changes = [map(code_at, 0), map(places[0], far), map(places[1], far)];
    space.apply(&compartment, changes).unwrap();
    let mut thread = compartment.thread(code_at, code_at).unwrap();
    let mut reach = |address: u64, write: bool| {
        let start = code_at + if write { 5 } else { 0 };
        let to = [
            (Reg::Rdx, Value::Word(address)),
            (Reg::Rip, Value::Word(start)),
        ];
        thread.set(&to).unwrap();
        thread.run().unwrap()
    };
    for (address, write) in [(places[0] + 8, false), (places[1] + 16, true)] {
        let expected = Exit::Memory {
            address: Chosen::of(address),
            write,
            execute: false,
        };
        assert_eq!(reach(address, write), expected);
    }
    // Both lead to the page as before once the host has it.
    pool.commit(far * PAGE, PAGE).unwrap();
    for address in places {
        assert_eq!(reach(address, true), Exit::Syscall);
        assert_eq!(reach(address, false), Exit::Syscall);
    }
}

/// The code counts in a page without a pause, while the kernel puts one page after another in
/// its place. Once a change is made, nothing is counted in the page that went.
#[test]
fn fr48_a_thread_that_runs_is_out_of_a_page_once_the_page_was_taken_away() {
    let Some(_alone) = alone() else { return };
    let pool = pool(3);
    let (code_at, data_at) = (0x40_0000, 0x7F12_3456_7000u64);
    // mov rdx, data_at; again: add qword [rdx], 1; jmp again
    let mut code = vec![0x48, 0xBA];
    code.extend(data_at.to_le_bytes());
    code.extend([0x48, 0x83, 0x02, 0x01, 0xEB, 0xFA]);
    pool.write(0, &code).unwrap();
    let count = |page: u64| {
        let mut bytes = [0; 8];
        pool.read(page * PAGE, &mut bytes).unwrap();
        u64::from_le_bytes(bytes)
    };
    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool.clone());
    let changes = [map(code_at, 0), map(data_at, 1)];
    space.apply(&compartment, changes).unwrap();
    std::thread::scope(|scope| {
        let counting = scope.spawn(|| {
            let mut thread = compartment.thread(code_at, code_at).unwrap();
            (thread.run().unwrap(), thread.place())
        });
        for round in 0..500 {
            let (here, next) = (1 + round % 2, 2 - round % 2);
            let from = count(here);
            while count(here) < from + 100 {
                std::hint::spin_loop();
            }
            space.apply(&compartment, [map(data_at, next)]).unwrap();
            let (last, from) = (count(here), count(next));
            while count(next) < from + 100 {
                std::hint::spin_loop();
            }
            assert_eq!(count(here), last, "round {round}");
        }
        let gone = Change::Unmap {
            guest: data_at,
            pages: 1,
        };
        space.apply(&compartment, [gone]).unwrap();
        let expected = Exit::Memory {
            address: Chosen::of(data_at),
            write: true,
            execute: false,
        };
        assert_eq!(counting.join().unwrap(), (expected, 0));
    });
}
