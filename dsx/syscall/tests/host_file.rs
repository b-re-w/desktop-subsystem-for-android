//! A process that maps a host file uses the host's own pages of it.
//!
//! This needs the computer's hypervisor. Where it is off, the test says so and passes without
//! running.
#![cfg(all(windows, target_arch = "x86_64"))]

use dsx_memory::{AddressSpace, Change, FileMemory, Pool, PAGE};
use dsx_syscall::{Access, Chosen, Compartment, Exit, SyscallTrap};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Arc;

const CODE_AT: u64 = 0x40_0000;
const DATA_AT: u64 = 0x60_0000;

/// A file that is gone when the test ends.
struct Temporary(std::path::PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn byte(file: &mut File, at: u64) -> u8 {
    let mut byte = [0];
    file.seek(SeekFrom::Start(at)).unwrap();
    file.read_exact(&mut byte).unwrap();
    byte[0]
}

#[test]
fn fr51_a_mapped_file_is_the_hosts_own_pages_of_it() {
    if !Compartment::available() {
        eprintln!("skipped: this computer's hypervisor is off");
        return;
    }
    let path = std::env::temp_dir().join(format!("dsx-host-file-{}", std::process::id()));
    let _gone = Temporary(path.clone());
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .unwrap();
    // A view has 64 pages. 129 pages and a little: the third view of the file is shorter than the
    // others. Each page holds its own number.
    for page in 0..129u8 {
        file.write_all(&[page; PAGE as usize]).unwrap();
    }
    file.write_all(&[129; 100]).unwrap();

    // inc byte [rsp]; mov al, [rsp]; syscall
    let code = [0xFE, 0x04, 0x24, 0x8A, 0x04, 0x24, 0x0F, 0x05];
    let pool = Arc::new(Pool::create(16 * PAGE).unwrap());
    pool.commit(0, PAGE).unwrap();
    pool.write(0, &code).unwrap();
    let compartment = Compartment::new(SyscallTrap::Target).unwrap();
    let mut space = AddressSpace::new(pool);
    let memory = FileMemory::of(&file, true).unwrap();
    let map = |pages, page, access| Change::MapFile {
        guest: DATA_AT + page * PAGE,
        pages,
        file: memory.handle(),
        at: page * PAGE,
        access,
    };
    let code_page = Change::Map {
        guest: CODE_AT,
        pages: 1,
        at: 0,
        access: Access::READ_EXECUTE,
    };
    // From inside the first view of the file to its end in the third.
    space
        .apply(&compartment, [code_page, map(127, 3, Access::READ)])
        .unwrap();
    let run = |page: u64| {
        let mut thread = compartment.thread(CODE_AT, DATA_AT + page * PAGE).unwrap();
        thread.run().unwrap()
    };
    let refused = |page| Exit::Memory {
        address: Chosen::of(DATA_AT + page * PAGE),
        write: true,
        execute: false,
    };
    assert_eq!(run(65), refused(65), "a page mapped to read is not written");

    // Two pages around where one view ends and the next begins, and the last, short one.
    space
        .apply(
            &compartment,
            [
                map(2, 63, Access::READ_WRITE),
                map(1, 129, Access::READ_WRITE),
            ],
        )
        .unwrap();
    for page in [63, 64, 129] {
        assert_eq!(run(page), Exit::Syscall);
        assert_eq!(
            byte(&mut file, page * PAGE),
            page as u8 + 1,
            "the host reads what the process wrote to page {page}"
        );
    }
    assert_eq!(
        run(65),
        refused(65),
        "the pages around them are as they were"
    );
    file.seek(SeekFrom::Start(63 * PAGE)).unwrap();
    file.write_all(&[90]).unwrap();
    assert_eq!(run(63), Exit::Syscall);
    assert_eq!(
        byte(&mut file, 63 * PAGE),
        91,
        "the process counted on from what the host wrote"
    );

    // A page the file does not have is refused, and so is every page once none is mapped.
    assert!(space
        .apply(&compartment, [map(1, 130, Access::READ)])
        .is_err());
    space
        .apply(
            &compartment,
            [Change::Unmap {
                guest: DATA_AT,
                pages: 256,
            }],
        )
        .unwrap();
    assert_eq!(run(63), refused(63));
    assert!(space
        .apply(&compartment, [map(1, 130, Access::READ)])
        .is_err());
    // Nothing of the file is held then: it can be made shorter once its memory is let go.
    assert!(file.set_len(PAGE).is_err());
    drop(memory);
    file.set_len(PAGE).unwrap();
}
