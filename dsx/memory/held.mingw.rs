//! Which pages a process holds on Windows: those in its working set, which are in use to the
//! host for as long as they are there.

use crate::{PAGE, VIEW};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::ProcessStatus::{
    K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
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
