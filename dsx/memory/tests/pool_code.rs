//! Whose view of a pool may hold code.
#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use dsx_memory::{CodeFile, Pool, PAGE, VIEW};

/// `mov eax, 42; ret`
const CODE: [u8; 6] = [0xb8, 0x2a, 0x00, 0x00, 0x00, 0xc3];

#[test]
fn fr48_the_maker_of_a_pool_runs_code_in_it_and_its_other_pages_stay_data() {
    let pool = Pool::create(64 * PAGE).unwrap();
    pool.commit(0, 4 * PAGE).unwrap();
    pool.write(2 * PAGE, &CODE).unwrap();
    pool.allow_code(2 * PAGE, PAGE).unwrap();
    // SAFETY: the page holds a whole function that takes nothing and returns a number.
    let code: extern "C" fn() -> u32 = unsafe { std::mem::transmute(pool.address(2 * PAGE)) };
    assert_eq!(code(), 42);
    // The page is still written and read as any other, and so are its neighbours.
    pool.write(3 * PAGE, &[7]).unwrap();
    let mut read = [0u8; 6];
    pool.read(2 * PAGE, &mut read).unwrap();
    assert_eq!(read, CODE);
    assert!(pool.allow_code(63 * PAGE, 2 * PAGE).is_err());
}

#[test]
fn fr48_code_shown_from_a_file_runs_in_the_pool_and_a_write_is_the_process_s_own_copy() {
    let mut bytes = vec![0u8; 2 * VIEW as usize];
    bytes[VIEW as usize..VIEW as usize + CODE.len()].copy_from_slice(&CODE);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pool-code-file");
    std::fs::write(&path, &bytes).unwrap();
    let file = CodeFile::open(&path).unwrap();
    assert_eq!(file.bytes(), bytes.as_slice());

    let pool = Pool::create(4 * VIEW).unwrap();
    pool.show_code(VIEW, &file, VIEW, VIEW).unwrap();
    assert!(
        pool.show_code(2 * VIEW, &file, VIEW, PAGE).is_err(),
        "a file is shown in whole pieces"
    );
    // SAFETY: the page holds a whole function that takes nothing and returns a number.
    let code: extern "C" fn() -> u32 = unsafe { std::mem::transmute(pool.address(VIEW)) };
    assert_eq!(code(), 42);
    let before = pool.code_pages(VIEW, VIEW).unwrap();
    assert_eq!(
        before.own, 0,
        "nothing was written: every page is the file's"
    );
    assert!(before.cached >= PAGE, "the page that ran is in memory");

    // SAFETY: the byte is inside the piece shown above, which may be written as a copy.
    unsafe { *pool.address(VIEW + PAGE) = 9 };
    let after = pool.code_pages(VIEW, VIEW).unwrap();
    assert_eq!(after.own, PAGE, "the page written is this process's own");
    #[cfg(windows)]
    {
        pool.rest_code().unwrap();
        let rested = pool.code_pages(VIEW, VIEW).unwrap();
        assert_eq!(rested.cached, 0, "the file's pages are let go of");
        assert_eq!(
            rested.own, PAGE,
            "and the process's own is not to be written out"
        );
        assert_eq!(code(), 42, "each is back as it is used");
        assert!(pool.code_pages(VIEW, VIEW).unwrap().cached >= PAGE);
        // SAFETY: as above.
        assert_eq!(unsafe { *pool.address(VIEW + PAGE) }, 9);
    }
    drop(pool);
    drop(file);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes,
        "the file itself is not written"
    );
}
