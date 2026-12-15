//! A window shows pages of a pool at addresses of the kernel's choosing.
#![cfg(any(windows, target_os = "linux"))]

use dsx_memory::{Pool, Window, PAGE};
use std::sync::atomic::{AtomicBool, Ordering};

fn pool() -> Pool {
    let pool = Pool::create(64 * PAGE).unwrap();
    pool.commit(0, 64 * PAGE).unwrap();
    pool
}

/// The byte at `at` in the window.
fn peek(window: &Window, at: u64) -> u8 {
    // SAFETY: the tests read only addresses they have shown a committed page at.
    unsafe { window.address().add(at as usize).read_volatile() }
}

#[test]
fn fr48_a_page_shown_in_a_window_is_the_pools_own_page() {
    let pool = pool();
    let window = Window::reserve(256 * PAGE).unwrap();
    // Pages of the pool out of order, side by side, at an address that is no multiple of
    // 64 KiB.
    window.show(3 * PAGE, &pool, 40 * PAGE, PAGE, true).unwrap();
    window.show(4 * PAGE, &pool, 5 * PAGE, PAGE, true).unwrap();
    window.show(5 * PAGE, &pool, 17 * PAGE, PAGE, true).unwrap();
    pool.write(40 * PAGE, &[1]).unwrap();
    pool.write(5 * PAGE + 8, &[2]).unwrap();
    pool.write(17 * PAGE, &[3]).unwrap();
    assert_eq!(
        (
            peek(&window, 3 * PAGE),
            peek(&window, 4 * PAGE + 8),
            peek(&window, 5 * PAGE)
        ),
        (1, 2, 3)
    );
    // What is written through the window is in the pool.
    // SAFETY: the page was shown for writing.
    unsafe {
        window
            .address()
            .add((4 * PAGE + 9) as usize)
            .write_volatile(7)
    };
    let mut read = [0];
    pool.read(5 * PAGE + 9, &mut read).unwrap();
    assert_eq!(read, [7]);
}

#[test]
fn fr48_a_run_of_pages_is_shown_and_an_address_shows_another_page_when_asked() {
    let pool = pool();
    let window = Window::reserve(256 * PAGE).unwrap();
    for page in 0..4 {
        pool.write((8 + page) * PAGE, &[10 + page as u8]).unwrap();
    }
    window
        .show(100 * PAGE, &pool, 8 * PAGE, 4 * PAGE, false)
        .unwrap();
    for page in 0..4 {
        assert_eq!(peek(&window, (100 + page) * PAGE), 10 + page as u8);
    }
    // Shown again, the address shows what is asked now.
    window
        .show(101 * PAGE, &pool, 11 * PAGE, PAGE, true)
        .unwrap();
    assert_eq!(peek(&window, 101 * PAGE), 13);
    // Hidden and shown again.
    window.hide(100 * PAGE, 4 * PAGE).unwrap();
    window.hide(0, 256 * PAGE).unwrap();
    window
        .show(100 * PAGE, &pool, 10 * PAGE, PAGE, true)
        .unwrap();
    assert_eq!(peek(&window, 100 * PAGE), 12);
}

#[test]
fn fr48_a_page_stays_there_for_a_thread_that_uses_it_while_it_is_shown_again() {
    let pool = pool();
    let window = Window::reserve(256 * PAGE).unwrap();
    pool.write(8 * PAGE, &[42]).unwrap();
    window
        .show(100 * PAGE, &pool, 8 * PAGE, PAGE, true)
        .unwrap();
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        // A page that went for a moment ends the test's process here.
        let reader = scope.spawn(|| {
            let mut reads = 0u64;
            while !over.load(Ordering::Relaxed) {
                assert_eq!(peek(&window, 100 * PAGE), 42);
                reads += 1;
            }
            reads
        });
        // The run grows by a page each time, and what was there is told again with it.
        for pages in 1..=50 {
            for _ in 0..100 {
                window
                    .show(100 * PAGE, &pool, 8 * PAGE, pages * PAGE, true)
                    .unwrap();
            }
        }
        over.store(true, Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
    });
}

#[test]
fn fr48_a_window_refuses_what_is_not_whole_pages_inside_it_or_inside_the_pool() {
    let pool = pool();
    let window = Window::reserve(16 * PAGE).unwrap();
    assert!(Window::reserve(100).is_err());
    assert!(window.show(16 * PAGE, &pool, 0, PAGE, true).is_err());
    assert!(window.show(8, &pool, 0, PAGE, true).is_err());
    assert!(window.show(0, &pool, 64 * PAGE, PAGE, true).is_err());
    assert!(window.show(0, &pool, 8, PAGE, true).is_err());
    assert!(window.hide(15 * PAGE, 2 * PAGE).is_err());
}
