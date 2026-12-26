//! Windows commits memory before it is used, and refuses once the paging file cannot hold more.

use std::ptr::null;
use windows_sys::Win32::Foundation::{
    ERROR_COMMITMENT_LIMIT, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_ENOUGH_QUOTA,
    ERROR_NO_SYSTEM_RESOURCES, ERROR_OUTOFMEMORY,
};
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};

pub(super) fn has_room(len: u64) -> bool {
    // SAFETY: a new range anywhere the system chooses, which is given back whole at once and
    // never touched.
    unsafe {
        let there = VirtualAlloc(
            null(),
            len.max(1) as usize,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_READWRITE,
        );
        !there.is_null() && VirtualFree(there, 0, MEM_RELEASE) != 0
    }
}

pub(super) fn is_refusal(why: &std::io::Error) -> bool {
    why.raw_os_error().is_some_and(|code| {
        matches!(
            code as u32,
            ERROR_COMMITMENT_LIMIT
                | ERROR_NOT_ENOUGH_MEMORY
                | ERROR_NOT_ENOUGH_QUOTA
                | ERROR_NO_SYSTEM_RESOURCES
                | ERROR_OUTOFMEMORY
        )
    })
}
