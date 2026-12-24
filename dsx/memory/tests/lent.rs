//! Memory of a guest's program that a program of the host borrows.
#![cfg(windows)]

use dsx_memory::{Borrowed, Lent, Pool, PAGE, VIEW};
use std::os::windows::io::{AsHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, PROCESS_DUP_HANDLE};

fn this_process() -> OwnedHandle {
    // SAFETY: a handle of this process's own, which the value then closes.
    unsafe {
        let handle = OpenProcess(PROCESS_DUP_HANDLE, 0, GetCurrentProcessId());
        assert!(!handle.is_null());
        OwnedHandle::from_raw_handle(handle.cast())
    }
}

#[test]
fn lfr8_a_borrower_has_the_lenders_own_pages_in_the_guests_order() {
    let pool = Pool::create(4 * VIEW).unwrap();
    pool.commit(0, 4 * VIEW).unwrap();
    // Two that follow each other, one before them, and one of another piece.
    let pages = [VIEW + PAGE, VIEW + 2 * PAGE, VIEW, 3 * VIEW + 5 * PAGE];
    for (index, &page) in pages.iter().enumerate() {
        pool.write(page, &[index as u8 + 1]).unwrap();
    }
    // Not where a range of the host's may begin, as a program's own pages need not.
    let address = 0x5f00_0000_3000;
    let lent = Lent::new(&pool, address, &pages).unwrap();
    let told = Lent::read(&mut lent.to_bytes().as_slice()).unwrap();
    assert_eq!(told, lent);

    let borrowed = Borrowed::new(&told, this_process().as_handle()).unwrap();
    assert_eq!(borrowed.as_ptr() as u64, address);
    assert_eq!(borrowed.len(), 4 * PAGE as usize);
    for index in 0..4 {
        // SAFETY: inside what is borrowed.
        let byte = unsafe { borrowed.as_ptr().add(index * PAGE as usize) };
        // SAFETY: as above.
        assert_eq!(unsafe { byte.read_volatile() }, index as u8 + 1);
        // SAFETY: as above.
        unsafe { byte.add(1).write_volatile(77) };
    }
    let mut byte = [0];
    pool.read(pages[3] + 1, &mut byte).unwrap();
    assert_eq!(byte, [77]);

    // The addresses are taken now, so the same memory once more is elsewhere.
    let again = Borrowed::new(&told, this_process().as_handle()).unwrap();
    assert_ne!(again.as_ptr() as u64, address);
    drop(borrowed);
    let third = Borrowed::new(&told, this_process().as_handle()).unwrap();
    assert_eq!(third.as_ptr() as u64, address);
}

#[test]
fn lfr8_a_loan_that_is_not_whole_pages_of_pieces_is_refused() {
    let pool = Pool::create(2 * VIEW).unwrap();
    pool.commit(0, VIEW).unwrap();
    assert!(Lent::new(&pool, 0x1000, &[]).is_err());
    assert!(Lent::new(&pool, 0x1001, &[0]).is_err());
    assert!(Lent::new(&pool, 0x1000, &[1]).is_err());
    let words = |words: &[u64]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
    for wrong in [
        // More runs than pages, runs that are not the length, one past its piece, none.
        words(&[0x1000, PAGE, 2, 4, 0, PAGE, 4, 0, PAGE]),
        words(&[0x1000, 2 * PAGE, 1, 4, 0, PAGE]),
        words(&[0x1000, 2 * PAGE, 1, 4, VIEW - PAGE, 2 * PAGE]),
        words(&[0x1000, 0, 0]),
        words(&[0x1000, PAGE, 1, 4]),
    ] {
        assert!(Lent::read(&mut wrong.as_slice()).is_err());
    }
}
