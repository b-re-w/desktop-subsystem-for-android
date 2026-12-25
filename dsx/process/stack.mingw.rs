//! What a host thread's stack keeps of the computer's memory.
//!
//! Windows gives a stack a page once it is touched, and never takes one back while the thread
//! lives. What a thread needed once, to begin or to make a partition, stays for as long as it
//! waits, and most threads of a guest wait for good.

use windows_sys::Win32::System::Memory::{
    DiscardVirtualMemory, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits;

const PAGE: usize = 4 << 10;

/// What is left of the stack below this function's own: the calls it makes have theirs there.
const BELOW: usize = 4 << 10;

/// Gives the host back the pages of this thread's stack that no function has now. They stay the
/// stack's: one that is used again is a page of any contents, for which the thread faults once,
/// in less than a microsecond.
#[inline(never)]
pub fn give_back() {
    let (mut low, mut high) = (0, 0);
    let mut there = MEMORY_BASIC_INFORMATION::default();
    let end = ((&raw const there as usize) - BELOW) & !(PAGE - 1);
    // SAFETY: the call writes the two numbers.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    let mut at = low;
    while at < end {
        // SAFETY: the call writes the structure, whose size it is told.
        let told = unsafe { VirtualQuery(at as _, &mut there, size_of_val(&there)) };
        if told == 0 || there.RegionSize == 0 {
            return;
        }
        let next = at + there.RegionSize;
        // Below the pages that were used are those that never were, and the one that tells the
        // host that the stack grows.
        if there.State == MEM_COMMIT && there.Protect == PAGE_READWRITE {
            // SAFETY: the pages are this thread's stack below every function that is in it, which
            // are this one and its callers, and the call's own. No other thread uses them. One
            // that fails leaves them as they were, which only takes memory.
            unsafe { DiscardVirtualMemory(at as _, next.min(end) - at) };
        }
        at = next;
    }
}

/// How many bytes of this thread's stack are in the computer's memory.
#[cfg(test)]
pub fn held() -> usize {
    use windows_sys::Win32::System::ProcessStatus::{
        K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let (mut low, mut high) = (0, 0);
    // SAFETY: the call writes the two numbers.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    let mut pages: Vec<PSAPI_WORKING_SET_EX_INFORMATION> = (low..high)
        .step_by(PAGE)
        .map(|at| PSAPI_WORKING_SET_EX_INFORMATION {
            VirtualAddress: at as _,
            ..Default::default()
        })
        .collect();
    // SAFETY: the call reads the addresses and writes what it knows of each, in the length told.
    let told = unsafe {
        K32QueryWorkingSetEx(
            GetCurrentProcess(),
            pages.as_mut_ptr().cast(),
            size_of_val(&pages[..]) as u32,
        )
    };
    assert_ne!(told, 0);
    // SAFETY: the call wrote flags, of which the lowest says whether the page is there.
    let there = pages
        .iter()
        .filter(|page| unsafe { page.VirtualAttributes.Flags } & 1 != 0);
    there.count() * PAGE
}
