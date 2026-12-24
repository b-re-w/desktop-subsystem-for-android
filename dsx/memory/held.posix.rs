//! Which pages of this process the host has in memory, on Linux and macOS.

use crate::PAGE;

/// How many pages of the host are asked about in one call.
const FEW: usize = 512;

/// Says for each page from `at` on whether the host has it in memory: 1 in `held` when it does.
/// `at` is where a page of the host begins.
pub(crate) fn pages(at: *const u8, held: &mut [u8]) {
    // SAFETY: the call only answers a number.
    let host_page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    // Pages of the guest in one of the host.
    let each = host_page / PAGE as usize;
    for (few, held) in held.chunks_mut(FEW * each).enumerate() {
        let mut there = [0; FEW];
        // SAFETY: the call only asks about the addresses, whatever is there, and writes a byte for
        // each page of the host, for which there is room.
        let told = unsafe {
            libc::mincore(
                at.wrapping_add(few * FEW * host_page).cast_mut().cast(),
                held.len() * PAGE as usize,
                there.as_mut_ptr(),
            )
        };
        for (page, held) in held.iter_mut().enumerate() {
            *held = u8::from(told == 0 && there[page / each] & 1 != 0);
        }
    }
}
