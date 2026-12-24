//! Calls to the host's kernel that the host's own code in a guest process makes on a guest thread:
//! with the mark that the thread's filter looks for ([`crate::pass::marked`]), and without the C
//! library.

#[cfg(target_arch = "aarch64")]
#[path = "raw.linuxArm64.rs"]
mod raw;
#[cfg(target_arch = "x86_64")]
#[path = "raw.linuxX64.rs"]
mod raw;

pub(crate) use raw::raw;

/// What the bell's count goes up by, where it stays for as long as the process does.
static ONE: u64 = 1;

/// Ends the calling thread: it stores 1 at `left`, rings `bell` if that is a descriptor, and ends. From
/// the store on it uses no memory but this program's, so whoever finds the 1 may take its stack away.
///
/// # Safety
///
/// `left` is an aligned word that may be written, every signal is held off, and nothing waits for the
/// thread to come back.
pub(crate) unsafe fn leave(left: *const std::sync::atomic::AtomicU32, bell: i32) -> ! {
    let ring = [bell as u64, std::ptr::from_ref(&ONE) as u64, 8, 0, 0, 0];
    let [bell_marked, one, len, ..] = crate::pass::marked(true, ring);
    let rings = u64::from(bell >= 0);
    // SAFETY: the caller's contract.
    unsafe {
        raw::leave(
            left.cast(),
            [bell_marked, one, len],
            rings,
            crate::pass::MARKED,
        )
    }
}

/// Makes a call that names no descriptor of the list's, marked.
///
/// # Safety
///
/// As [`raw`].
#[inline(always)]
pub(crate) unsafe fn own(number: libc::c_long, arguments: [u64; 6]) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { raw(number as u64, crate::pass::marked(false, arguments)) }
}

/// Makes a call on the descriptor that is its first argument, marked.
///
/// # Safety
///
/// As [`raw`].
#[inline(always)]
pub(crate) unsafe fn on_descriptor(number: libc::c_long, arguments: [u64; 6]) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { raw(number as u64, crate::pass::marked(true, arguments)) }
}
