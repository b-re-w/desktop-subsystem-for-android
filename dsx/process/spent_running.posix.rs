//! How long the host ran the calling thread, on Linux and macOS: its own clock.

pub(super) fn ran() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the call writes one time, of the calling thread.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

pub(super) fn nanoseconds(ran: u64) -> Option<u64> {
    Some(ran)
}
