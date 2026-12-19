//! Pieces of a pool side by side: the memory a guest shares with a device of the host.
#![cfg(any(windows, target_os = "linux"))]

use dsx_memory::{Gathered, Pool, VIEW};

#[test]
fn fr26_pieces_of_the_pool_side_by_side_are_the_pools_own_pages() {
    let pool = Pool::create(4 * VIEW).unwrap();
    pool.commit(0, 4 * VIEW).unwrap();
    pool.write(3 * VIEW + 1, &[31]).unwrap();
    pool.write(VIEW + 2, &[11]).unwrap();
    // Out of order, as the kernel hands out what it has free.
    let gathered = Gathered::new(&pool, &[3 * VIEW, VIEW]).unwrap();
    assert_eq!(gathered.len(), 2 * VIEW as usize);
    let at = |offset: usize| {
        // SAFETY: inside the view, which lives as long as the test.
        unsafe { gathered.as_ptr().add(offset) }
    };
    // SAFETY: as above.
    unsafe {
        assert_eq!(at(1).read_volatile(), 31);
        assert_eq!(at(VIEW as usize + 2).read_volatile(), 11);
        // What the device writes is in the pool, and the other way round.
        at(VIEW as usize + 3).write_volatile(12);
    }
    let mut byte = [0];
    pool.read(VIEW + 3, &mut byte).unwrap();
    assert_eq!(byte, [12]);
    pool.write(3 * VIEW + 4, &[34]).unwrap();
    // SAFETY: as above.
    assert_eq!(unsafe { at(4).read_volatile() }, 34);

    // Only whole pieces of the pool are shown.
    assert!(Gathered::new(&pool, &[]).is_err());
    assert!(Gathered::new(&pool, &[VIEW / 2]).is_err());
    assert!(Gathered::new(&pool, &[4 * VIEW]).is_err());
}
