//! What a host thread's stack keeps of the computer's memory.
//!
//! macOS gives a stack a page once it is touched, and never takes one back while the thread
//! lives. What a thread needed once stays for as long as it waits, and most threads of a guest
//! wait for good.

/// The size of a page of the host's on Apple silicon.
const PAGE: usize = 16 << 10;

/// What is left of the stack below this function's own: the calls it makes have theirs there.
const BELOW: usize = 4 << 10;

/// Lets the host have the pages of this thread's stack that no function has now, as soon as
/// something else needs them and without writing them anywhere. They stay the stack's. Until the
/// host takes them they count for the process.
#[inline(never)]
pub fn give_back() {
    let mark = 0u8;
    let end = ((&raw const mark as usize) - BELOW) & !(PAGE - 1);
    // SAFETY: both only read what the system knows of this thread.
    let (high, len) = unsafe {
        let me = libc::pthread_self();
        let high = libc::pthread_get_stackaddr_np(me) as usize;
        (high, libc::pthread_get_stacksize_np(me))
    };
    let low = (high - len).next_multiple_of(PAGE);
    if low < end {
        // SAFETY: the pages are this thread's stack below every function that is in it, which are
        // this one and its callers, and the call's own. No other thread uses them. One that fails
        // leaves them as they were, which only takes memory.
        unsafe { libc::madvise(low as *mut _, end - low, libc::MADV_FREE) };
    }
}
