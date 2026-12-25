//! How long the calling thread was on a processor, finer than the host's own times, which count in
//! ticks.

use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::GetCurrentThread;
use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

/// The cycles this thread ran.
pub fn cycles() -> u64 {
    let mut cycles = 0;
    // SAFETY: the call writes one number, for the calling thread.
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    cycles
}

/// How fast [`cycles`] counts, from the fastest of a few short stretches of plain work.
pub fn cycles_a_nanosecond() -> f64 {
    let stretch = || {
        let (began, ran) = (Instant::now(), cycles());
        while began.elapsed() < Duration::from_millis(1) {
            std::hint::spin_loop();
        }
        (cycles() - ran) as f64 / began.elapsed().as_nanos() as f64
    };
    (0..5).map(|_| stretch()).fold(f64::MIN, f64::max)
}
