//! ARM64's virtual counter in a compartment on macOS. Hypervisor.framework gives a processor
//! `mach_absolute_time` less the offset it was made with, which is 0
//! (`compartment.macosArm64.rs`), so both are one counter. It stands still while the computer
//! sleeps and goes on from there after it, for the host and for a compartment.

use super::{Counter, Unsure};

#[repr(C)]
struct Timebase {
    numerator: u32,
    denominator: u32,
}

extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut Timebase) -> i32;
}

pub(super) fn vouched() -> Result<Counter, Unsure> {
    let mut timebase = Timebase {
        numerator: 0,
        denominator: 0,
    };
    // SAFETY: the call fills the structure it is given.
    let code = unsafe { mach_timebase_info(&mut timebase) };
    if code != 0 || timebase.numerator == 0 {
        return Err(Unsure::NoCounter);
    }
    // One count is numerator / denominator nanoseconds.
    let frequency = 1_000_000_000 * u64::from(timebase.denominator) / u64::from(timebase.numerator);
    if frequency == 0 {
        return Err(Unsure::NoCounter);
    }
    Ok(Counter {
        frequency,
        slack: 0,
        epoch: || 1 << super::LAG_BITS,
        slept: || 0,
        // SAFETY: the call reads a counter and nothing else.
        now: || unsafe { mach_absolute_time() },
    })
}
