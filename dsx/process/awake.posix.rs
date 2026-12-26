//! The clock that stands still while a Linux computer or a Mac sleeps.

/// Linux names what runs on `CLOCK_BOOTTIME`.
#[cfg(target_os = "linux")]
const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
/// The Mac's `CLOCK_MONOTONIC` runs on while it sleeps.
#[cfg(target_os = "macos")]
const CLOCK: libc::clockid_t = libc::CLOCK_UPTIME_RAW;

/// How long the computer has been awake since it booted.
pub fn awake_time() -> std::time::Duration {
    // SAFETY: a plain structure of numbers, which the call fills in; it fails only for a clock
    // the system does not have.
    unsafe {
        let mut time: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(CLOCK, &mut time);
        std::time::Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }
}
