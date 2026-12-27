//! Where the memory is that a process has of its own and does not hold, on Windows.
//!
//! What is committed to a process and not in its working set is one of three things: Windows packed it or
//! wrote it to its disk, it is in RAM still and nobody holds it, or nobody ever touched it. The counters of a
//! process tell none of them apart. Windows says of each page where it is, in the words of
//! `QueryWorkingSetEx` for a page that is not valid, which its documentation does not name. So this process
//! asks once about pages of its own, of which it knows where they are, and says nothing when the answer is
//! another ([`tells`]).
//!
//! Whether a page that went is packed in RAM or on the disk Windows tells nobody. Nor does it matter for what a
//! process has: neither is given back.

use crate::PAGE;
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::ptr::null;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualFree, VirtualQueryEx, VirtualUnlock, MEMORY_BASIC_INFORMATION, MEM_COMMIT,
    MEM_PRIVATE, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// How many pages are asked about in one call.
const AT_ONCE: usize = 4096;

/// What a process has of its own and does not hold, in bytes. The rest of what is committed to it and not in
/// its working set was never touched, or is a page of a file that it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Elsewhere {
    /// Windows packed it or wrote it to its disk.
    pub moved: u64,
    /// It is in RAM, for whoever asks first.
    pub unheld: u64,
}

/// Where a page is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Held,
    Unheld,
    Moved,
    /// Nobody touched it.
    Nowhere,
}

fn place(flags: usize) -> Place {
    match (flags & 1, flags >> 22 & 3) {
        (1, _) => Place::Held,
        (_, 1) => Place::Unheld,
        (_, 2) => Place::Moved,
        _ => Place::Nowhere,
    }
}

/// Calls `each` with the place of each of `pages` pages of `process` from `at`. `None` when Windows does not
/// say.
fn places(process: HANDLE, at: usize, pages: usize, mut each: impl FnMut(Place)) -> Option<()> {
    let page = PAGE as usize;
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut asked: Vec<PSAPI_WORKING_SET_EX_INFORMATION> =
        vec![unsafe { std::mem::zeroed() }; pages.min(AT_ONCE)];
    for first in (0..pages).step_by(AT_ONCE) {
        let few = &mut asked[..(pages - first).min(AT_ONCE)];
        for (number, one) in few.iter_mut().enumerate() {
            one.VirtualAddress = (at + (first + number) * page) as *mut c_void;
        }
        // SAFETY: the buffer is `few`, of the size given. The call reads no address in it.
        let told = unsafe {
            K32QueryWorkingSetEx(process, few.as_mut_ptr().cast(), size_of_val(few) as u32)
        };
        if told == 0 {
            return None;
        }
        // SAFETY: the call filled the words.
        few.iter()
            .for_each(|one| each(place(unsafe { one.VirtualAttributes.Flags })));
    }
    Some(())
}

/// Whether this Windows says where a page is as [`place`] reads it.
fn tells() -> bool {
    let page = PAGE as usize;
    // SAFETY: new memory anywhere the system chooses, which is this function's alone and is freed below.
    unsafe {
        let at = VirtualAlloc(null(), 2 * page, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        if at.is_null() {
            return false;
        }
        at.cast::<u8>().write_volatile(1);
        // Of a page that is not locked this takes it out of the working set, and says that it was not.
        VirtualUnlock(at, page);
        let mut said = Vec::new();
        let asked = places(GetCurrentProcess(), at as usize, 2, |place| {
            said.push(place)
        });
        VirtualFree(at, 0, MEM_RELEASE);
        asked.is_some() && matches!(said[..], [Place::Unheld | Place::Moved, Place::Nowhere])
    }
}

/// What `process` has of its own and does not hold. It needs the right to ask for all about the process
/// (`PROCESS_QUERY_INFORMATION`), reads none of its memory and brings none of it back. `None` when Windows
/// does not say.
pub fn elsewhere(process: BorrowedHandle<'_>) -> Option<Elsewhere> {
    static TELLS: OnceLock<bool> = OnceLock::new();
    if !*TELLS.get_or_init(tells) {
        return None;
    }
    let process: HANDLE = process.as_raw_handle();
    let mut found = Elsewhere::default();
    let mut at = 0usize;
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut region: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let size = size_of::<MEMORY_BASIC_INFORMATION>();
    // SAFETY: the structure is of the size given. The call reads nothing at the address.
    while unsafe { VirtualQueryEx(process, at as *const c_void, &mut region, size) } != 0 {
        let begins = region.BaseAddress as usize;
        if region.State == MEM_COMMIT && region.Type == MEM_PRIVATE {
            let pages = region.RegionSize / PAGE as usize;
            places(process, begins, pages, |place| match place {
                Place::Moved => found.moved += PAGE,
                Place::Unheld => found.unheld += PAGE,
                Place::Held | Place::Nowhere => {}
            })?;
        }
        at = begins.checked_add(region.RegionSize)?;
    }
    // Every process has memory, so the first question was refused.
    (at != 0).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsHandle;

    #[test]
    fn nfr1_a_page_that_was_never_touched_is_told_from_one_that_went() {
        assert!(tells(), "this Windows says where a page is in another way");
    }

    #[test]
    fn nfr1_memory_that_a_process_let_go_of_is_counted_and_untouched_memory_is_not() {
        const PAGES: usize = 1024;
        let page = PAGE as usize;
        let child = std::process::Command::new("cmd")
            .arg("/c")
            .arg("pause")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(elsewhere(child.as_handle()).is_some(), "another process");
        drop(child.stdin);
        // SAFETY: new memory of this test's own, written inside its length.
        let at = unsafe {
            VirtualAlloc(
                null(),
                2 * PAGES * page,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
        };
        for number in 0..PAGES {
            // SAFETY: as above.
            unsafe { at.cast::<u8>().add(number * page).write_volatile(1) };
        }
        // SAFETY: as above.
        unsafe { VirtualUnlock(at, PAGES * page) };
        let mut counted = [0; 2];
        // SAFETY: the handle is this process's own.
        places(
            unsafe { GetCurrentProcess() },
            at as usize,
            2 * PAGES,
            |place| match place {
                Place::Moved | Place::Unheld => counted[0] += 1,
                Place::Nowhere => counted[1] += 1,
                Place::Held => {}
            },
        )
        .unwrap();
        // SAFETY: the memory is this test's, and nobody uses it any more.
        unsafe { VirtualFree(at, 0, MEM_RELEASE) };
        assert_eq!(counted, [PAGES, PAGES]);
    }
}
