//! The host's clock on Linux: its monotonic clock, `CLOCK_MONOTONIC`, read as it is.
//!
//! On a Linux host a guest process reads that clock without the guest's kernel (the call
//! passes), so the kernel's clock is that same clock: the two never disagree.

/// The host's monotonic clock, in nanoseconds.
pub(super) fn monotonic() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a whole timespec of this frame's; the clock always exists.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

#[cfg(test)]
mod tests {
    use super::monotonic;

    fn host_monotonic() -> u64 {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: as in `monotonic`.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
    }

    #[test]
    fn fr49_the_kernels_clock_reads_what_a_guest_process_reads_from_the_host() {
        // A reading of the host's clock that a guest process makes itself, the kernel's, and the
        // host's again: the kernel's lies between them, as one clock's readings do.
        for _ in 0..1000 {
            let before = host_monotonic();
            let kernel = monotonic();
            let after = host_monotonic();
            assert!(
                before <= kernel && kernel <= after,
                "{before} {kernel} {after}"
            );
        }
    }
}
