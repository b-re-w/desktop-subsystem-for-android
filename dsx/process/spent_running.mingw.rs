//! How long the host ran the calling thread, on Windows: its cycles. The thread's times count by the
//! host's ticks, which are far longer than a request.

use windows_sys::Win32::System::Threading::GetCurrentThread;
use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

pub(super) fn ran() -> u64 {
    let mut cycles = 0;
    // SAFETY: the call writes one number, of the calling thread.
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    cycles
}

/// The cycles are those of the processor's time stamp counter, which goes at one pace.
#[cfg(target_arch = "x86_64")]
pub(super) fn nanoseconds(ran: u64) -> Option<u64> {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    static PACE: OnceLock<f64> = OnceLock::new();
    // SAFETY: every x86-64 processor has the counter, and Windows lets programs read it.
    let counter = || unsafe { std::arch::x86_64::_rdtsc() };
    let pace = PACE.get_or_init(|| {
        let (from, at) = (Instant::now(), counter());
        std::thread::sleep(Duration::from_millis(20));
        from.elapsed().as_nanos() as f64 / counter().wrapping_sub(at) as f64
    });
    Some((ran as f64 * pace) as u64)
}

/// An ARM64 processor counts the cycles it ran, whose length changes with its speed.
#[cfg(target_arch = "aarch64")]
pub(super) fn nanoseconds(_: u64) -> Option<u64> {
    None
}
