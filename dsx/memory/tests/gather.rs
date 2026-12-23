//! Pieces of a pool side by side: the memory a guest shares with a device of the host.
#![cfg(any(windows, unix))]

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

/// A piece the kernel lent to a program of the host stays that program's when the kernel retires
/// it: what is there stays for the program, and the kernel has new memory of zeros there, so
/// nothing the kernel writes later reaches the program.
#[cfg(windows)]
#[test]
fn pr7_a_retired_piece_stays_its_holders_and_the_kernel_has_new_memory() {
    let pool = Pool::create(4 * VIEW).unwrap();
    pool.commit(0, 4 * VIEW).unwrap();
    pool.write(VIEW + 5, &[55]).unwrap();
    let (section, made) = pool.piece(VIEW).expect("committed");
    // The program's view, of the piece's own memory and nothing else.
    let held = Gathered::of_sections(&[section], &[VIEW], false).unwrap();
    assert!(pool.retire(VIEW + 1, VIEW).is_err(), "only whole pieces");
    let gone = pool.retire(VIEW, 2 * VIEW).unwrap();
    assert_eq!(gone.len(), 2);
    assert_eq!(gone[0], (VIEW, made));
    assert!(pool.piece(VIEW).is_none());
    pool.commit(VIEW, VIEW).unwrap();
    let mut byte = [9];
    pool.read(VIEW + 5, &mut byte).unwrap();
    assert_eq!(byte, [0], "the kernel's memory there is new");
    pool.write(VIEW + 5, &[66]).unwrap();
    // SAFETY: inside the view, which lives as long as the test.
    assert_eq!(
        unsafe { held.as_ptr().add(5).read_volatile() },
        55,
        "the holder keeps what was there, and sees nothing of what came after"
    );
}

/// A piece made to be lent sets nothing aside until it is first touched, wherever that is: a
/// program's touch in its view commits the piece in the piece's own section, so the pool's view
/// has it too, and the kernel's commit of a piece commits it for the program.
#[cfg(windows)]
#[test]
fn nfr1_a_lent_piece_is_committed_only_when_it_is_first_touched() {
    let pool = Pool::create(4 * VIEW).unwrap();
    assert!(pool.reserve(VIEW + 1, VIEW).is_err(), "only whole pieces");
    pool.reserve(VIEW, 2 * VIEW).unwrap();
    assert_eq!(pool.committed(), 0, "reserving commits nothing");
    let (first, _) = pool.piece(VIEW).expect("a piece to lend");
    let (second, _) = pool.piece(2 * VIEW).expect("a piece to lend");
    let lent = Gathered::of_sections(&[first, second], &[VIEW, 2 * VIEW], true).unwrap();
    // SAFETY: inside the view, which lives as long as the test.
    unsafe { lent.as_ptr().add(VIEW as usize + 7).write_volatile(77) };
    // The kernel has the touched piece where it was, as it is.
    pool.commit(2 * VIEW, VIEW).unwrap();
    assert_eq!(pool.committed(), VIEW, "only the touched piece");
    let mut byte = [0];
    pool.read(2 * VIEW + 7, &mut byte).unwrap();
    assert_eq!(byte, [77]);
    pool.commit(VIEW, VIEW).unwrap();
    pool.write(VIEW + 3, &[33]).unwrap();
    // SAFETY: as above.
    assert_eq!(unsafe { lent.as_ptr().add(3).read_volatile() }, 33);
    assert_eq!(pool.committed(), 2 * VIEW);
}

#[test]
fn nfr1_pieces_side_by_side_say_where_they_are_in_the_pool() {
    use dsx_memory::views::{registered_views, Key, View};
    let pool = Pool::create(4 * VIEW).unwrap();
    pool.commit(0, 4 * VIEW).unwrap();
    let gathered = Gathered::new(&pool, &[3 * VIEW, VIEW]).unwrap();
    let base = gathered.as_ptr() as u64;
    let said = |base: u64| -> Vec<View> {
        (registered_views().into_iter())
            .filter(|view| (base..base + 2 * VIEW).contains(&view.address))
            .collect()
    };
    assert_eq!(
        said(base),
        [
            View {
                address: base,
                length: VIEW,
                key: Key::Kernel(3 * VIEW),
            },
            View {
                address: base + VIEW,
                length: VIEW,
                key: Key::Kernel(VIEW),
            },
        ]
    );
    drop(gathered);
    assert_eq!(said(base), []);
}

/// What a program maps of the kernel's lent pieces says where each is in the kernel's memory,
/// so the host counts the page the kernel and the program both have once.
#[cfg(windows)]
#[test]
fn nfr1_lent_pieces_say_where_they_are_in_the_kernels_memory() {
    use dsx_memory::views::{registered_views, Key};
    let pool = Pool::create(4 * VIEW).unwrap();
    pool.commit(0, 4 * VIEW).unwrap();
    let (first, _) = pool.piece(3 * VIEW).expect("committed");
    let (second, _) = pool.piece(VIEW).expect("committed");
    let lent = Gathered::of_sections(&[first, second], &[3 * VIEW, VIEW], false).unwrap();
    let base = lent.as_ptr() as u64;
    let keys: Vec<(u64, Key)> = (registered_views().into_iter())
        .filter(|view| (base..base + 2 * VIEW).contains(&view.address))
        .map(|view| (view.address - base, view.key))
        .collect();
    assert_eq!(
        keys,
        [(0, Key::Kernel(3 * VIEW)), (VIEW, Key::Kernel(VIEW))]
    );
    assert!(
        Gathered::of_sections(&[first], &[], false).is_err(),
        "a place for each piece"
    );
}

/// Pieces the pool lent are one file of the host's own: the pool, a view of the pieces, a window
/// and whoever is given the file have the same memory, and the pool has its own again, of zeros,
/// once they are retired.
#[cfg(unix)]
#[test]
fn pr7_lent_pieces_are_the_same_memory_wherever_they_are_shown() {
    use dsx_memory::{Access, Window};
    use std::os::fd::AsFd;
    let pool = Pool::create(4 * VIEW).unwrap();
    pool.commit(0, 4 * VIEW).unwrap();
    pool.write(2 * VIEW, &[22]).unwrap();
    pool.write(3 * VIEW, &[33]).unwrap();
    assert!(pool.lend(&[VIEW / 2], true).is_err(), "only whole pieces");
    let file = pool.lend(&[3 * VIEW, VIEW], true).unwrap();
    let given = Gathered::of_file(file.as_fd(), 2 * VIEW as usize, true).unwrap();
    drop(file);
    let gathered = Gathered::new(&pool, &[VIEW, 2 * VIEW, 3 * VIEW]).unwrap();
    let window = Window::reserve(4 * VIEW).unwrap();
    let write = Access {
        read: true,
        write: true,
        execute: false,
    };
    window.show(0, &pool, 0, 4 * VIEW, write).unwrap();
    let mut byte = [9];
    pool.read(3 * VIEW, &mut byte).unwrap();
    assert_eq!(byte, [0], "a lent piece reads as zeros");
    // SAFETY: inside the views, which live as long as the test.
    unsafe {
        given.as_ptr().add(5).write_volatile(55);
        assert_eq!(pool.address(3 * VIEW + 5).read_volatile(), 55);
        let third = 2 * VIEW as usize;
        assert_eq!(gathered.as_ptr().add(third + 5).read_volatile(), 55);
        let shown = window.address().add(3 * VIEW as usize + 5);
        assert_eq!(shown.read_volatile(), 55);
        // The piece between them is the pool's own still.
        assert_eq!(
            gathered.as_ptr().add(VIEW as usize).read_volatile(),
            22,
            "a piece that is not lent"
        );
    }
    // The kernel's own marks of its pages leave a lent piece as it is.
    pool.commit(3 * VIEW, VIEW).unwrap();
    pool.read(3 * VIEW + 5, &mut byte).unwrap();
    assert_eq!(byte, [55]);
    let gone = pool.retire(VIEW, 3 * VIEW).unwrap();
    assert_eq!(gone.len(), 1, "no piece is in the file any more");
    pool.commit(3 * VIEW, VIEW).unwrap();
    pool.read(3 * VIEW + 5, &mut byte).unwrap();
    assert_eq!(byte, [0], "the pool's memory there is new");
    pool.write(3 * VIEW + 5, &[66]).unwrap();
    // SAFETY: as above.
    assert_eq!(
        unsafe { given.as_ptr().add(5).read_volatile() },
        55,
        "the holder keeps what was there"
    );
}
