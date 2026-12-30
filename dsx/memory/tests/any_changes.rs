//! Whatever the queue of changes says, a process attaches memory only where a program has addresses, and
//! only memory that is there for that. Or it refuses the change, which ends it.
//!
//! Each round begins with changes as the kernel queues them and breaks a few words of their records, as they
//! are in the queue.
#![cfg(windows)]

mod any;

use any::{rounds, Any};
use dsx_memory::{
    Access, AddressSpace, Attach, Change, Changes, FileMemory, Memory, Pool, PAGE, USER_END, VIEW,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Error, Result};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_FREE, PAGE_READONLY,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The pool of the test: a few pieces, so that changes meet.
const PIECES: u64 = 4;
const LEN: u64 = PIECES * VIEW;
/// The first words of the queue, before its records of four.
const HEADER: usize = 6;
/// The fields of a record that says that a piece is given, and one that a file is attached.
const GIVE: u64 = 1 << 13;
const FILE: u64 = 1 << 9;
/// No handle of this process, whatever is done to it below 32 bits.
const NO_HANDLE: u64 = 0x4000_0000;

/// A compartment that takes only what a process may do.
#[derive(Default)]
struct Strict(RefCell<BTreeMap<u64, Access>>);

/// Whether all of the `len` bytes at `base` are addresses that something of this process has.
fn is_taken(base: *const u8, len: u64) -> bool {
    let (mut at, end) = (base as u64, base as u64 + len);
    while at < end {
        let mut about = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: the call writes one structure of the size it is told.
        let told = unsafe { VirtualQuery(at as _, &mut about, size_of_val(&about)) };
        if told == 0 || about.State == MEM_FREE {
            return false;
        }
        at = about.BaseAddress as u64 + about.RegionSize as u64;
    }
    true
}

impl Attach for Strict {
    type Error = Error;

    unsafe fn attach(
        &self,
        guest: u64,
        memory: Memory,
        at: u64,
        len: u64,
        access: Access,
    ) -> Result<()> {
        assert!(guest % PAGE == 0 && at % PAGE == 0 && len % PAGE == 0 && len > 0);
        assert!(guest + len <= USER_END, "{guest:#x} is no program's");
        assert!(at + len <= memory.len, "{memory:?} is shorter");
        assert!(is_taken(memory.base, memory.len), "{memory:?}");
        assert!(
            memory.write || !access.write,
            "{memory:?} is not to be written"
        );
        for page in (guest..guest + len).step_by(PAGE as usize) {
            self.0.borrow_mut().insert(page, access);
        }
        Ok(())
    }

    fn detach(&self, guest: u64, len: u64) -> Result<()> {
        assert!(guest % PAGE == 0 && guest + len <= USER_END, "{guest:#x}");
        self.0
            .borrow_mut()
            .retain(|&at, _| at < guest || guest + len <= at);
        Ok(())
    }

    fn settle(&self) -> Result<()> {
        Ok(())
    }

    fn noted(&self, guest: u64, len: u64) {
        assert!(guest % PAGE == 0 && guest + len <= USER_END, "{guest:#x}");
    }

    fn has_room(&self, guest: u64) {
        assert!(guest % PAGE == 0 && guest < USER_END, "{guest:#x}");
    }

    fn release(&self, memory: Memory) -> Result<()> {
        assert!(is_taken(memory.base, memory.len), "{memory:?}");
        Ok(())
    }
}

/// Another handle of this process to the piece of `pool` at `at`.
fn another(pool: &Pool, at: u64) -> u64 {
    let (handle, _) = pool.piece(at).unwrap();
    let mut made: HANDLE = std::ptr::null_mut();
    // SAFETY: a second handle of this process to the same section, which is this function's to give.
    let done = unsafe {
        let this = GetCurrentProcess();
        DuplicateHandle(
            this,
            handle as _,
            this,
            &mut made,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    assert_ne!(done, 0, "{}", Error::last_os_error());
    made as u64
}

/// A change as the kernel queues them.
fn change(any: &mut Any, pool: &Pool, file: u32) -> Change {
    let guest = 0x40_0000 + any.below(24) * PAGE;
    let pages = 1 + any.below(6);
    let at = any.below(LEN / PAGE - pages) * PAGE;
    let own = match any.once_in(2) {
        true => at,
        false => any.below(LEN / PAGE - pages) * PAGE,
    };
    let piece = any.below(PIECES) * VIEW;
    let access = any.one_of(&[Access::READ, Access::READ_WRITE, Access::READ_EXECUTE]);
    match any.below(14) {
        0 | 1 => Change::Map {
            guest,
            pages,
            at,
            access,
        },
        2 => Change::MapFile {
            guest,
            pages,
            file,
            at,
            access: Access::READ,
        },
        3 | 4 => Change::MapOwn {
            guest,
            pages,
            at,
            own,
            access,
        },
        5 => Change::Noted {
            guest,
            pages,
            at,
            own,
            access,
        },
        6 => Change::Whole { guest, at, own },
        7 => Change::Unmap { guest, pages },
        8 => Change::ReadOnly { guest, pages },
        9 => Change::Bring {
            guest,
            pages,
            at,
            own,
        },
        10 => Change::Drop { pages, at, own },
        11 => Change::Home {
            guest,
            pages,
            at,
            own,
        },
        12 => Change::Copy {
            at,
            from: (at + PAGE) % LEN,
        },
        _ => match any.once_in(2) {
            true => Change::Take { at: piece },
            false => Change::Give {
                at: piece,
                handle: another(pool, piece),
                stays: any.once_in(2),
                there: any.number() as u16,
            },
        },
    }
}

/// Whether the process would end at `change` by touching what is not there, which this test cannot show.
fn touches_nothing(change: &Change, there: &Pool) -> bool {
    match *change {
        Change::Bring { at, pages, .. } | Change::Home { at, pages, .. } => {
            let end = pages.checked_mul(PAGE).and_then(|len| at.checked_add(len));
            end.is_some_and(|end| end <= LEN)
                && (at / VIEW * VIEW..at + pages * PAGE)
                    .step_by(VIEW as usize)
                    .any(|piece| !there.has_given(piece))
        }
        _ => false,
    }
}

/// The words of the queue, which this test has in memory of its own.
#[repr(C, align(4096))]
struct Queue([AtomicU64; PAGE as usize / 8]);

#[test]
fn x_fr2_a_process_takes_no_change_that_reaches_beyond_what_is_its() {
    let pool = Pool::create(LEN).unwrap();
    pool.commit(0, LEN).unwrap();
    let path = std::env::temp_dir().join(format!("dsx-any-changes-{}", std::process::id()));
    std::fs::write(&path, vec![5; LEN as usize]).unwrap();
    let on_disk = std::fs::File::open(&path).unwrap();
    let file = FileMemory::of(&on_disk, false).unwrap();
    // Another process's memory, for all that this one knows, on both sides of what is made below.
    let others: Vec<Vec<u8>> = (0..8).map(|_| vec![0xA5; VIEW as usize]).collect();
    // Each change that is refused by an assertion would say so.
    let says = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let (mut held, mut refused) = (0u64, 0u64);
    let tried = catch_unwind(AssertUnwindSafe(|| {
        rounds(|any| {
            let there = Arc::new(Pool::open(LEN).unwrap());
            let mut space = AddressSpace::new(there.clone());
            let compartment = Strict::default();
            let all: Vec<Change> = (0..PIECES)
                .map(|piece| Change::Give {
                    at: piece * VIEW,
                    handle: another(&pool, piece * VIEW),
                    stays: false,
                    there: 0,
                })
                .collect();
            space.apply(&compartment, all).unwrap();
            for _ in 0..1 + any.below(12) {
                let words = Queue([const { AtomicU64::new(0) }; PAGE as usize / 8]);
                // SAFETY: a page of this frame's, which stays for as long as the queue.
                let queue = unsafe { Changes::over(words.0.as_ptr().cast_mut().cast(), 1) };
                let one = change(any, &pool, file.handle());
                assert!(queue.push(one));
                let record = &words.0[HEADER..HEADER + 4];
                for field in record {
                    if any.once_in(6) {
                        let word = field.load(Ordering::Relaxed);
                        field.store(any.broken(word), Ordering::Relaxed);
                    }
                }
                // A number that is no handle now could be one of this test's own, which would be closed. A
                // process has none that it could lose so: the host ends it.
                let flags = record[3].load(Ordering::Relaxed);
                let gives = matches!(queue.waiting(None).next(), Some(Change::Give { .. }));
                if gives
                    && !matches!(one, Change::Give { handle, .. }
                    if handle == record[0].load(Ordering::Relaxed))
                {
                    record[0].store(NO_HANDLE | any.below(1 << 20) << 2, Ordering::Relaxed);
                    record[3].store(flags | GIVE, Ordering::Relaxed);
                }
                if flags & FILE != 0 && flags >> 32 != u64::from(file.handle()) {
                    let none = (NO_HANDLE | any.below(1 << 20) << 2) << 32;
                    record[3].store(flags & u64::from(u32::MAX) | none, Ordering::Relaxed);
                }
                let taken = queue.take();
                assert_eq!(taken.len(), 1);
                if touches_nothing(&taken[0], &there) {
                    refused += 1;
                    continue;
                }
                let done = catch_unwind(AssertUnwindSafe(|| space.apply(&compartment, &taken)));
                match done {
                    Ok(Ok(())) => held += 1,
                    Ok(Err(_)) => {
                        refused += 1;
                        break;
                    }
                    Err(why) => {
                        let said = why.downcast_ref::<String>().map_or_else(
                            || *why.downcast_ref::<&str>().unwrap_or(&"no words"),
                            String::as_str,
                        );
                        assert!(
                            said.contains("a change the kernel's process does not make"),
                            "{:?}: {said}",
                            taken[0]
                        );
                        refused += 1;
                        break;
                    }
                }
            }
        })
    }));
    std::panic::set_hook(says);
    if let Err(why) = tried {
        // Nothing was printed when it was said.
        match why.downcast_ref::<String>() {
            Some(said) => panic!("{said}"),
            None => std::panic::resume_unwind(why),
        }
    }
    println!("{held} changes held, and {refused} were refused");
    assert!(held > 0 && refused > 0);
    assert!(others.iter().flatten().all(|&byte| byte == 0xA5));
    drop((file, on_disk));
    let _ = std::fs::remove_file(path);
}

/// The kernel's process queues none of these, and each names something behind what a program or the pool has
/// by one page.
#[test]
fn x_fr2_a_change_one_page_beyond_the_end_is_refused() {
    let pool = Arc::new(Pool::create(LEN).unwrap());
    pool.commit(0, LEN).unwrap();
    let refused = |change: Change| {
        let mut space = AddressSpace::new(pool.clone());
        let applied = AssertUnwindSafe(|| space.apply(&Strict::default(), [change]).is_err());
        catch_unwind(applied).unwrap_or(true)
    };
    let map = |guest, pages, at| Change::Map {
        guest,
        pages,
        at,
        access: Access::READ,
    };
    assert!(
        !refused(map(USER_END - PAGE, 1, LEN - PAGE)),
        "the last page"
    );
    for change in [
        map(USER_END, 1, 0),
        map(USER_END - PAGE, 2, 0),
        map(u64::MAX - PAGE + 1, 1, 0),
        map(0x40_0000, 2, LEN - PAGE),
        map(0x40_0000, u64::MAX / PAGE, 0),
        map(0x40_0001, 1, 0),
        Change::Unmap {
            guest: 0,
            pages: USER_END / PAGE + 1,
        },
        Change::ReadOnly {
            guest: USER_END,
            pages: 1,
        },
        Change::Whole {
            guest: USER_END,
            at: 0,
            own: 0,
        },
        Change::MapOwn {
            guest: 0x40_0000,
            pages: 1,
            at: 0,
            own: LEN,
            access: Access::READ,
        },
        Change::MapFile {
            guest: 0x40_0000,
            pages: 1,
            file: 0,
            at: 0u64.wrapping_sub(2 * PAGE),
            access: Access::READ,
        },
        Change::Take { at: LEN },
        Change::Drop {
            pages: 2,
            at: 0,
            own: LEN - PAGE,
        },
    ] {
        assert!(refused(change), "{change:?}");
    }
}

/// What the kernel's process keeps for a program of the host's to have too is data to that process, wherever
/// its pages come from.
#[test]
fn x_fr2_a_piece_to_lend_is_never_code_in_the_pool() {
    use windows_sys::Win32::System::Memory::{
        VirtualProtect, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READWRITE,
    };
    let pool = Pool::create(2 * VIEW).unwrap();
    pool.reserve(0, VIEW).unwrap();
    let (section, _) = pool.piece(0).unwrap();
    let lent = dsx_memory::Gathered::of_sections(&[section], true).unwrap();
    // SAFETY: inside the view, which lives as long as the test. The page comes by this touch.
    unsafe { lent.as_ptr().write_volatile(1) };
    let mut about = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: the call writes one structure of the size it is told.
    let told = unsafe { VirtualQuery(pool.address(0).cast(), &mut about, size_of_val(&about)) };
    assert_ne!(told, 0);
    assert_eq!(
        (about.AllocationProtect, about.Protect),
        (PAGE_READWRITE, PAGE_READWRITE)
    );
    for code in [PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE] {
        let mut before = 0;
        // SAFETY: a page of the pool's that nothing else uses.
        let done =
            unsafe { VirtualProtect(pool.address(0).cast(), PAGE as usize, code, &mut before) };
        assert_eq!(done, 0, "it became {code:#x}");
    }
    // It is less than data where that is asked for.
    let mut before = 0;
    // SAFETY: as above.
    let done = unsafe {
        VirtualProtect(
            pool.address(0).cast(),
            PAGE as usize,
            PAGE_READONLY,
            &mut before,
        )
    };
    assert_ne!(done, 0);
}
