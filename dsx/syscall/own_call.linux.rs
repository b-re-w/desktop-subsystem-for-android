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
