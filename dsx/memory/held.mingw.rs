//! Which pages a process holds on Windows: those in its working set, which are in use to the
//! host for as long as they are there.

use crate::{PAGE, VIEW};
use std::ffi::c_void;
use std::ops::Range;
use windows_sys::Win32::System::Memory::{
    VirtualQuery, VirtualUnlock, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_MAPPED, PAGE_GUARD,
    PAGE_NOACCESS,
};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, K32QueryWorkingSetEx, PROCESS_MEMORY_COUNTERS,
    PSAPI_WORKING_SET_EX_INFORMATION,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The pages of a view, a bit each.
const PAGES: usize = (VIEW / PAGE) as usize;

/// How many views the host is asked about in one call.
pub(crate) const FEW: usize = 16;

/// The pages this process holds of each view that begins at one of `bases`, the first in the
/// lowest bit. What is not there is not held. No more than [`FEW`] of them.
pub(crate) fn held(bases: &[*const u8]) -> [u16; FEW] {
    // SAFETY: the pseudo handle of this process needs no closing.
    held_by(unsafe { GetCurrentProcess() }, bases)
}

/// As [`held`], of what `process` holds. None of its threads runs for it. One that is gone holds none.
pub(crate) fn held_by(process: HANDLE, bases: &[*const u8]) -> [u16; FEW] {
    let mut pages = [0; FEW];
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut asked: [PSAPI_WORKING_SET_EX_INFORMATION; FEW * PAGES] = unsafe { std::mem::zeroed() };
    let asked = &mut asked[..bases.len() * PAGES];
    for (one, at) in asked.iter_mut().zip(
        bases
            .iter()
            .flat_map(|base| (0..PAGES).map(|page| base.wrapping_add(page * PAGE as usize))),
    ) {
        one.VirtualAddress = at.cast_mut().cast();
    }
    // SAFETY: the buffer is `asked`, of the size given. The call reads no address in it, and
    // refuses a handle that is of no process.
    let told = unsafe {
        K32QueryWorkingSetEx(
            process,
            asked.as_mut_ptr().cast(),
            size_of_val(asked) as u32,
        )
    };
    if told != 0 {
        for (at, one) in asked.iter().enumerate() {
            // SAFETY: the call filled the attributes; bit 0 says the page is in the working set.
            let there = unsafe { one.VirtualAttributes.Flags & 1 } as u16;
            pages[at / PAGES] |= there << (at % PAGES);
        }
    }
    pages
}

/// How many bytes are in this process's working set, or nothing where the host does not say.
fn working_set() -> Option<u64> {
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut read: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = size_of_val(&read) as u32;
    // SAFETY: the buffer is `read`, of the size given, and the process is this one.
    let told = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut read, size) };
    (told != 0).then_some(read.WorkingSetSize as u64)
}

/// Has this process hold no page of the sections and files that it shows at the addresses of `ranges`, for as
/// long as `goes_on` says so, which is asked before each of its views. What is in them stays, and a page is
/// held again as it is touched, which may be while this goes on.
///
/// Returns by how much the working set got smaller, and whether it came to the end.
pub(crate) fn rest_views(ranges: &[Range<usize>], goes_on: &dyn Fn() -> bool) -> (u64, bool) {
    let before = working_set();
    let mut whole = true;
    'all: for range in ranges {
        let mut at = range.start;
        while at < range.end {
            if !goes_on() {
                whole = false;
                break 'all;
            }
            // SAFETY: zeros are a value of the type, and the call fills it.
            let mut about: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: the call only asks about an address, whatever is there.
            let told =
                unsafe { VirtualQuery(at as *const c_void, &mut about, size_of_val(&about)) };
            if told == 0 {
                break;
            }
            let end = (about.BaseAddress as usize + about.RegionSize).min(range.end);
            let shown = about.State == MEM_COMMIT
                && about.Type == MEM_MAPPED
                && about.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0;
            if shown {
                // Unlocking pages that are not locked takes them out of the working set. The call then says
                // that they were not locked, and fails where the view went meanwhile: neither matters here.
                // SAFETY: the call changes only which pages this process holds. They stay readable, and
                // keep what is in them.
                unsafe { VirtualUnlock(at as *const c_void, end - at) };
            }
            at = end;
        }
    }
    let gone = match (before, working_set()) {
        (Some(before), Some(after)) => before.saturating_sub(after),
        _ => 0,
    };
    (gone, whole)
}

/// Says for each page from `at` on whether this process holds it: 1 in `held` when it does.
pub(crate) fn pages(at: *const u8, held: &mut [u8]) {
    for (few, held) in held.chunks_mut(FEW * PAGES).enumerate() {
        let from = at.wrapping_add(few * FEW * VIEW as usize);
        let bases: [_; FEW] = std::array::from_fn(|view| from.wrapping_add(view * VIEW as usize));
        let told = self::held(&bases[..held.len().div_ceil(PAGES)]);
        for (page, held) in held.iter_mut().enumerate() {
            *held = (told[page / PAGES] >> (page % PAGES) & 1) as u8;
        }
    }
}
