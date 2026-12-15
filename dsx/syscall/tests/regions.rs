//! A guest process has the addresses a host program has, however few the compartment's are.
//!
//! This needs the computer's hypervisor. Where it is off, the tests say so and pass without
//! running.
#![cfg(windows)]

use dsx_memory::{AddressSpace, Change, Pool, PAGE, REGION};
use dsx_syscall::x86_64::{self, Reg, Value};
use dsx_syscall::{Access, Compartment, Exit, SyscallTrap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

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
            .apply(&compartment, &[map(code_at, 0), map(data_at, 1)])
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
        space.apply(&compartment, &[map(code_at, 0)]).unwrap();
        let mut thread = compartment.thread(code_at, code_at).unwrap();
        let expected = Exit::Memory {
            address,
            write: true,
            execute: false,
        };
        assert_eq!(thread.run().unwrap(), expected);
    }
}

/// Two threads touch memory in more regions than the compartment has room for. One goes
/// through them all; the other reads its own region without a pause and stops at the first
/// value that is not its own, which is what it would see through a way to a place that is
/// another region's by now.
#[test]
fn fr54_memory_in_more_regions_than_there_is_room_for_is_all_there() {
    let Some(_alone) = alone() else { return };
    const REGIONS: u64 = 7;
    let region = |index: u64| 0x1000_0000_0000 + index * 33 * REGION;
    let value = |index: u64| 0x0101_0101 * (index + 1);
    let pool = pool(REGIONS + 2);
    let compartment = Compartment::with_room(SyscallTrap::Target, 4).unwrap();
    let mut space = AddressSpace::new(pool.clone());
    let (walk_at, watch_at) = (0x40_0000, 0x40_1000);
    let mut walk = Vec::new();
    for index in 1..REGIONS {
        pool.write((index + 2) * PAGE, &value(index).to_le_bytes())
            .unwrap();
        // mov rdx, region; mov rax, [rdx]; syscall
        walk.extend([0x48, 0xBA]);
        walk.extend(region(index).to_le_bytes());
        walk.extend([0x48, 0x8B, 0x02, 0x0F, 0x05]);
    }
    // jmp to the beginning
    walk.push(0xE9);
    walk.extend((-(walk.len() as i32 + 4)).to_le_bytes());
    pool.write(0, &walk).unwrap();
    // mov rdx, region(0); mov ecx, value(0); again: mov rax, [rdx]; cmp rax, rcx; je again; syscall
    pool.write(2 * PAGE, &value(0).to_le_bytes()).unwrap();
    let mut watch = vec![0x48, 0xBA];
    watch.extend(region(0).to_le_bytes());
    watch.push(0xB9);
    watch.extend((value(0) as u32).to_le_bytes());
    watch.extend([0x48, 0x8B, 0x02, 0x48, 0x39, 0xC8, 0x74, 0xF8, 0x0F, 0x05]);
    pool.write(PAGE, &watch).unwrap();
    let mut changes = vec![map(walk_at, 0), map(watch_at, 1)];
    changes.extend((0..REGIONS).map(|index| map(region(index), index + 2)));
    space.apply(&compartment, &changes).unwrap();

    let space = Mutex::new(space);
    let over = AtomicBool::new(false);
    let back = |address| {
        let mut space = space.lock().unwrap();
        space.bring_back(&compartment, address).unwrap()
    };
    std::thread::scope(|scope| {
        let watching = scope.spawn(|| {
            let mut thread = compartment.thread(watch_at, watch_at).unwrap();
            let mut returns = 0;
            loop {
                match thread.run().unwrap() {
                    // The code's own region gives way too, and the other thread may have
                    // brought either back first.
                    Exit::Memory { address, .. } => {
                        let back = back(address);
                        returns += u32::from(back && address == region(0));
                    }
                    Exit::Stopped if over.load(Ordering::SeqCst) => return returns,
                    left => panic!("{left:?} with {:#x?}", thread.get(&[Reg::Rax])),
                }
            }
        });
        let mut thread = compartment.thread(walk_at, walk_at).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        let mut seen = 0u64;
        while Instant::now() < until {
            match thread.run().unwrap() {
                Exit::Memory { address, .. } => drop(back(address)),
                Exit::Syscall => {
                    let expected = value(seen % (REGIONS - 1) + 1);
                    assert_eq!(thread.get(&[Reg::Rax]).unwrap(), [expected]);
                    seen += 1;
                }
                left => panic!("{left:?}"),
            }
        }
        over.store(true, Ordering::SeqCst);
        for place in 0..2 {
            compartment.stop(place).unwrap();
        }
        let returns = watching.join().unwrap();
        eprintln!("{seen} reads, the watched region came back {returns} times");
        assert!(seen > 100 && returns > 10);
    });
}

#[test]
fn fr54_every_place_this_computer_has_room_for_can_be_used() {
    let Some(_alone) = alone() else { return };
    // More than the compartment has room for at once, so every place is given.
    const REGIONS: u64 = 4200;
    let region = |index: u64| (index + 1) * 7 * REGION;
    let pool = pool(2);
    // mov rax, [rdx]; syscall
    pool.write(0, &[0x48, 0x8B, 0x02, 0x0F, 0x05]).unwrap();
    pool.write(PAGE, &42u64.to_le_bytes()).unwrap();
    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool);
    let code_at = 0x40_0000;
    for index in 0..REGIONS {
        space
            .apply(&compartment, &[map(code_at, 0), map(region(index), 1)])
            .unwrap();
        let mut thread = compartment.thread(code_at, code_at).unwrap();
        thread
            .set(&[(Reg::Rdx, Value::Word(region(index)))])
            .unwrap();
        let mut left = thread.run().unwrap();
        while let Exit::Memory { address, .. } = left {
            assert!(space.bring_back(&compartment, address).unwrap());
            left = thread.run().unwrap();
        }
        assert_eq!(left, Exit::Syscall);
        assert_eq!(thread.get(&[Reg::Rax]).unwrap(), [42], "region {index}");
    }
}
