//! Whose view of a pool may hold code.
#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use dsx_memory::{Pool, PAGE};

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
