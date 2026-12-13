//! The clock that stands still while a Windows computer sleeps: the unbiased interrupt time.

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32;
}

/// How long the computer has been awake since it booted. The clock `Instant` reads runs on
/// while it sleeps.
#[cfg(windows)]
pub fn awake_time() -> std::time::Duration {
    let mut hundreds_of_ns = 0u64;
    // SAFETY: the call fills in the one value it is given, and fails only without one.
    unsafe { QueryUnbiasedInterruptTime(&mut hundreds_of_ns) };
    std::time::Duration::from_nanos(hundreds_of_ns.saturating_mul(100))
}
