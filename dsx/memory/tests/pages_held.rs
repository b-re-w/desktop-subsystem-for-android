//! Which pages of the pool are in the host's memory, on every host.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use dsx_memory::{Pool, PAGE, VIEW};

/// The kernel asks which of its free pages take memory. One that was given and never touched takes
/// none, one that was written does, and asking touches none.
#[test]
fn nfr1_a_page_takes_memory_once_it_is_written() {
    const PAGES: usize = (VIEW / PAGE) as usize;
    let pool = Pool::create(1024 * VIEW).unwrap();
    // Further than one question to the host reaches, on each side of where the next one begins.
    let written = [0, 3, 511, 700];
    pool.commit(0, 1024 * VIEW).unwrap();
    let there = |at: usize| {
        let mut held = [7; PAGES];
        pool.pages_held(at as u64 * VIEW, &mut held);
        held
    };
    for at in [0, 1, 700] {
        assert_eq!(there(at), [0; PAGES], "view {at}");
    }
    for at in written {
        pool.write(at as u64 * VIEW, &[1; VIEW as usize]).unwrap();
    }
    let mut all = vec![7; 1024 * PAGES];
    pool.pages_held(0, &mut all);
    for at in 0..1024 {
        let wanted = [u8::from(written.contains(&at)); PAGES];
        assert_eq!(all[at * PAGES..][..PAGES], wanted, "view {at}");
    }
    assert_eq!(there(3), [1; PAGES]);
    // Past the end there is nothing.
    let mut past = [7; 2 * PAGES];
    pool.pages_held(1023 * VIEW, &mut past);
    assert_eq!(past, [0; 2 * PAGES]);
}
