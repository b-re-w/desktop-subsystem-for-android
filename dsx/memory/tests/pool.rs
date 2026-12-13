//! Who gets to hold a pool.
#![cfg(windows)]

use dsx_memory::{Pool, PAGE};
use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};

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
