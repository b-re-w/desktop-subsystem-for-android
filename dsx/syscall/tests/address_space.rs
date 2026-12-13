//! A process's address space in a compartment: the pages the kernel maps are the pages the
//! code sees, and a write to a shared page gets a private copy.
//!
//! This needs the computer's hypervisor. Where it is off, the test says so and passes without
//! running.
#![cfg(windows)]

use dsx_memory::{AddressSpace, Attach, Change, Pool, PAGE};
use dsx_syscall::{Access, Compartment, Exit, SyscallTrap};
use std::sync::Arc;

const CODE_AT: u64 = 0x40_0000;
const DATA_AT: u64 = 0x60_0000;

// Pool pages.
const CODE: u64 = 0;
const SHARED: u64 = PAGE;
const COPY: u64 = 2 * PAGE;

#[test]
fn fr48_a_write_to_a_shared_page_lands_in_a_private_copy() {
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return;
    }
    // mov al, [DATA_AT]; inc al; mov [DATA_AT], al; syscall
    let code = [
        0x8A, 0x04, 0x25, 0x00, 0x00, 0x60, 0x00, 0xFE, 0xC0, 0x88, 0x04, 0x25, 0x00, 0x00, 0x60,
        0x00, 0x0F, 0x05,
    ];
    let pool = Arc::new(Pool::create(16 * PAGE).unwrap());
    pool.commit(0, 3 * PAGE).unwrap();
    pool.write(CODE, &code).unwrap();
    pool.write(SHARED, &[41]).unwrap();

    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool.clone());
    // As after a fork: the data page is shared with another process, so it is read-only.
    space
        .apply(
            &compartment,
            &[
                Change::Map {
                    guest: CODE_AT,
                    pages: 1,
                    at: CODE,
                    access: Access::READ_EXECUTE,
                },
                Change::Map {
                    guest: DATA_AT,
                    pages: 1,
                    at: SHARED,
                    access: Access::READ,
                },
            ],
        )
        .unwrap();
    let mut thread = compartment.thread(CODE_AT, CODE_AT + 0x800).unwrap();

    // The read goes through; the write leaves the compartment.
    assert_eq!(
        thread.run().unwrap(),
        Exit::Memory {
            address: DATA_AT,
            write: true,
            execute: false
        }
    );
    // What the kernel does: copy the page, and map the copy writable for this process only.
    let (shared, access) = space.lookup(DATA_AT).unwrap();
    assert_eq!((shared, access), (SHARED, Access::READ));
    pool.copy(shared, COPY, PAGE).unwrap();
    space
        .apply(
            &compartment,
            &[Change::Map {
                guest: DATA_AT,
                pages: 1,
                at: COPY,
                access: Access::READ_WRITE,
            }],
        )
        .unwrap();

    // The same instruction runs again and the code goes on to its system call.
    assert_eq!(thread.run().unwrap(), Exit::Syscall);
    let mut byte = [0];
    pool.read(COPY, &mut byte).unwrap();
    assert_eq!(byte, [42], "the write is in the private copy");
    pool.read(SHARED, &mut byte).unwrap();
    assert_eq!(byte, [41], "the other process's page is as it was");

    // Unmapped, the page is gone for the code: the same code faults at its first read.
    space
        .apply(
            &compartment,
            &[Change::Unmap {
                guest: DATA_AT,
                pages: 1,
            }],
        )
        .unwrap();
    let mut again = compartment.thread(CODE_AT, CODE_AT + 0x800).unwrap();
    let exit = again.run().unwrap();
    let gone = Exit::Memory {
        address: DATA_AT,
        write: false,
        execute: false,
    };
    if exit != gone {
        // Which page the code still reached says what the hypervisor kept: the copy counts one
        // more when the last mapping stayed, the shared page when the first one came back.
        let (mut copy, mut shared) = ([0], [0]);
        pool.read(COPY, &mut copy).unwrap();
        pool.read(SHARED, &mut shared).unwrap();
        let second = Attach::detach(&compartment, DATA_AT, PAGE as usize).is_ok();
        panic!(
            "the page is still there after it was unmapped: the code left with {exit:?}, not \
             {gone:?}; the copy holds {} (42 before), the shared page {} (41 before), and \
             detaching the page a second time {}",
            copy[0],
            shared[0],
            if second { "succeeded" } else { "failed" }
        );
    }
}
