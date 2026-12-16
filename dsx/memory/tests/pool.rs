//! Who gets to hold a pool, and what the host keeps for it.
#![cfg(windows)]

use dsx_memory::{Access, AddressSpace, Attach, Change, Memory, Pool, PAGE};
use std::sync::Arc;
use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
use windows_sys::Win32::System::ProcessStatus::{
    QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// How many of the `pages` pages from `at` hold host memory in this process now.
fn held(pool: &Pool, at: u64, pages: u64) -> usize {
    let mut asked: Vec<PSAPI_WORKING_SET_EX_INFORMATION> = (0..pages)
        .map(|page| {
            // SAFETY: the structure is plain data, and zero is a valid value of it.
            let mut one: PSAPI_WORKING_SET_EX_INFORMATION = unsafe { std::mem::zeroed() };
            one.VirtualAddress = pool.address(at + page * PAGE).cast();
            one
        })
        .collect();
    // SAFETY: the buffer is `asked`, of the length given, and the process is this one.
    let read = unsafe {
        QueryWorkingSetEx(
            GetCurrentProcess(),
            asked.as_mut_ptr().cast(),
            std::mem::size_of_val(asked.as_slice()) as u32,
        )
    };
    assert_ne!(read, 0);
    asked
        .iter()
        // SAFETY: the call filled the attributes; bit 0 says the page is in the working set.
        .filter(|one| unsafe { one.VirtualAttributes.Flags } & 1 != 0)
        .count()
}

/// The host counts what is committed against all it can ever give, so a pool takes only what is
/// used, and gives back what there is of a range that is there only in part.
#[test]
fn nfr1_a_pool_commits_only_what_is_used() {
    const PART: u64 = 64 << 10;
    let pool = Pool::create(64 << 30).unwrap();
    assert_eq!(pool.committed(), 0);
    pool.commit(5 * PART + 10, 1).unwrap();
    pool.commit(5 * PART, PART).unwrap();
    assert_eq!(pool.committed(), PART);

    let place = |at: u64| pool.address(at) as u64;
    assert!(pool.touched(place(8 * PART + 9)));
    assert!(pool.touched(place(8 * PART + 9)), "it is there already");
    assert!(pool.touched(place(pool.len() - 1)));
    assert!(!pool.touched(place(0) - 1), "not the pool's");
    assert!(!pool.touched(place(0) + pool.len()), "not the pool's");
    pool.shut(8 * PART, PAGE, true).unwrap();
    assert!(!pool.touched(place(8 * PART)), "refused, but there");
    pool.shut(8 * PART, PAGE, false).unwrap();
    assert_eq!(pool.committed(), 3 * PART);

    pool.write(5 * PART, &[7; PART as usize]).unwrap();
    pool.write(8 * PART, &[8; PART as usize]).unwrap();
    pool.discard(0, 8 * PART + PAGE).unwrap();
    assert_eq!(pool.committed(), 3 * PART, "nothing more is there for it");
    let mut there = [1; PART as usize];
    pool.read(5 * PART, &mut there).unwrap();
    assert!(there.iter().all(|&byte| byte == 0));
    pool.read(8 * PART, &mut there).unwrap();
    assert_eq!((there[0], there[PAGE as usize]), (0, 8));
}

/// What a discard costs does not depend on how large the pool is. Were it to, each of these
/// would take some 10 ms, and all of them more than half a second.
#[test]
fn nfr1_giving_pages_back_costs_the_same_in_a_large_pool() {
    const CHUNK: u64 = 64 << 10;
    let pool = Pool::create(1 << 30).unwrap();
    pool.commit(0, pool.len()).unwrap();
    let chunks: Vec<u64> = (0..64).map(|chunk| chunk * (16 << 20)).collect();
    for &at in &chunks {
        pool.write(at, &[7; CHUNK as usize]).unwrap();
        pool.write(at + CHUNK, &[8]).unwrap();
    }
    let began = std::time::Instant::now();
    for &at in &chunks {
        pool.discard(at, CHUNK).unwrap();
    }
    let took = began.elapsed();
    assert!(took < std::time::Duration::from_millis(200), "{took:?}");
    for &at in &chunks {
        let mut there = [1; CHUNK as usize + 1];
        pool.read(at, &mut there).unwrap();
        assert!(there[..CHUNK as usize].iter().all(|&byte| byte == 0));
        assert_eq!(there[CHUNK as usize], 8, "the page behind is as it was");
        // Reading, writing and no more.
        pool.write(at + CHUNK, &[9]).unwrap();
    }
    // The pool's last pages have none behind them.
    pool.discard(pool.len() - CHUNK, CHUNK).unwrap();
}

#[test]
fn nfr1_the_memory_of_discarded_pages_goes_back_to_the_host() {
    const PAGES: u64 = 256;
    let pool = Pool::create(2 * PAGES * PAGE).unwrap();
    pool.commit(0, PAGES * PAGE).unwrap();
    for page in 0..PAGES {
        pool.write(page * PAGE, &[7]).unwrap();
    }
    assert_eq!(held(&pool, 0, PAGES), PAGES as usize);

    // The kernel frees all but the first eight pages.
    pool.discard(8 * PAGE, (PAGES - 8) * PAGE).unwrap();
    assert_eq!(
        held(&pool, 8 * PAGE, PAGES - 8),
        0,
        "no freed page holds host memory"
    );
    assert_eq!(held(&pool, 0, 8), 8, "the pages in use are not touched");
    let mut byte = [0];
    pool.read(0, &mut byte).unwrap();
    assert_eq!(byte, [7]);
}

/// A compartment that has this process touch what is attached, as a hypervisor does.
struct Touches;

impl Attach for Touches {
    type Error = std::io::Error;

    unsafe fn attach(
        &self,
        _guest: u64,
        memory: Memory,
        at: u64,
        len: u64,
        _access: Access,
    ) -> std::io::Result<()> {
        for page in (0..len).step_by(PAGE as usize) {
            // SAFETY: the caller attaches `len` bytes of committed memory.
            unsafe { memory.base.add((at + page) as usize).read_volatile() };
        }
        Ok(())
    }

    fn detach(&self, _guest: u64, _len: u64) -> std::io::Result<()> {
        Ok(())
    }

    fn settle(&self) -> std::io::Result<()> {
        Ok(())
    }

    fn release(&self, _memory: Memory) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn nfr1_an_address_space_lets_go_of_the_pages_it_no_longer_has() {
    const GUEST: u64 = 0x40_0000;
    let pool = Arc::new(Pool::create(64 * PAGE).unwrap());
    pool.commit(0, 64 * PAGE).unwrap();
    for page in 0..32 {
        pool.write(page * PAGE, &[page as u8 + 1]).unwrap();
    }
    let mut space = AddressSpace::new(Arc::clone(&pool));
    let map = |at: u64, pages: u64| Change::Map {
        guest: GUEST,
        pages,
        at: at * PAGE,
        access: Access::READ_WRITE,
    };
    let unmap = |from: u64, pages: u64| Change::Unmap {
        guest: GUEST + from * PAGE,
        pages,
    };
    space.apply(&Touches, &[map(0, 16), unmap(4, 12)]).unwrap();
    assert_eq!(held(&pool, 0, 4), 4, "what is attached stays");
    assert_eq!(held(&pool, 4 * PAGE, 12), 0, "what was unmapped does not");
    space.apply(&Touches, &[map(16, 4)]).unwrap();
    assert_eq!(held(&pool, 0, 4), 0, "nor what another page replaced");
    space.clear(&Touches).unwrap();
    assert_eq!(
        held(&pool, 16 * PAGE, 4),
        0,
        "nor anything of a space that ended"
    );
    // They are the kernel's to give back or to use again, so nothing in them changed.
    for page in 0..32 {
        let mut byte = [0];
        pool.read(page * PAGE, &mut byte).unwrap();
        assert_eq!(byte, [page as u8 + 1]);
    }
}

#[test]
fn nfr1_a_discarded_page_reads_zero_and_is_used_again_without_a_new_commit() {
    let pool = Pool::create(4 * PAGE).unwrap();
    pool.commit(0, 2 * PAGE).unwrap();
    pool.write(PAGE, &[1, 2, 3]).unwrap();
    pool.discard(PAGE, PAGE).unwrap();
    let mut bytes = [9; 3];
    pool.read(PAGE, &mut bytes).unwrap();
    assert_eq!(
        bytes,
        [0, 0, 0],
        "the next owner of the page sees none of the last one's data"
    );
    pool.write(PAGE, &[4]).unwrap();
    pool.read(PAGE, &mut bytes[..1]).unwrap();
    assert_eq!(bytes[0], 4);
}

#[test]
fn nfr1_pages_are_given_back_whole_and_only_inside_the_pool() {
    let pool = Pool::create(4 * PAGE).unwrap();
    pool.commit(0, 4 * PAGE).unwrap();
    assert!(pool.discard(1, PAGE).is_err());
    assert!(pool.discard(0, PAGE + 1).is_err());
    assert!(pool.discard(3 * PAGE, 2 * PAGE).is_err());
    pool.discard(0, 0).unwrap();
}

/// Another view of `pool`, as a guest process opens one from a handle it was given.
fn opened(pool: &Pool) -> Pool {
    use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
    let mut own: HANDLE = std::ptr::null_mut();
    // SAFETY: a second handle of this process to the same pool.
    let done = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            pool.handle() as HANDLE,
            GetCurrentProcess(),
            &mut own,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    assert_ne!(done, 0);
    // SAFETY: the handle was made above for this view alone.
    unsafe { Pool::open(own as usize, pool.len()) }.unwrap()
}

#[test]
fn fr48_a_process_that_opened_a_pool_runs_no_code_in_it() {
    let pool = Pool::create(16 * PAGE).unwrap();
    pool.commit(0, PAGE).unwrap();
    let opened = opened(&pool);
    pool.write(0, &[5]).unwrap();
    let mut read = [0u8; 1];
    opened.read(0, &mut read).unwrap();
    assert_eq!(read, [5]);
    assert_eq!(
        opened.allow_code(0, PAGE).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[test]
fn fr52_a_process_the_owner_starts_does_not_inherit_the_pool() {
    let pool = Pool::create(4 * PAGE).unwrap();
    let mut flags = 0;
    // SAFETY: the handle is the pool's own and open; the call writes its flags.
    let read = unsafe { GetHandleInformation(pool.handle() as HANDLE, &mut flags) };
    assert_ne!(read, 0);
    assert_eq!(
        flags & HANDLE_FLAG_INHERIT,
        0,
        "a process is given the pool, it does not come with being started"
    );
}

#[test]
fn nfr1_a_view_that_left_is_back_at_its_addresses_with_what_others_wrote() {
    let pool = Pool::create(64 * PAGE).unwrap();
    pool.commit(0, 2 * PAGE).unwrap();
    pool.write(8, b"before").unwrap();
    let there = opened(&pool);
    let at = there.address(0);
    for word in [b"first!", b"second"] {
        // SAFETY: nobody else knows of this view.
        unsafe {
            there.leave().unwrap();
            there.leave().unwrap();
        }
        pool.write(8, word).unwrap();
        there.come_back().unwrap();
        there.come_back().unwrap();
        assert_eq!(there.address(0), at);
        let mut read = [0; 6];
        there.read(8, &mut read).unwrap();
        assert_eq!(&read, word);
        there.write(PAGE, word).unwrap();
        pool.read(PAGE, &mut read).unwrap();
        assert_eq!(&read, word);
    }
    // SAFETY: as above. One that is away goes too.
    unsafe { there.leave().unwrap() };
}
