//! The time stamp counter in a compartment on Windows.
//!
//! A partition's counter is the host's with an offset that stays while the computer does not
//! sleep, the same for each of its processors. The hypervisor sets it when the partition is made
//! and when the counter is written, both times to what its own reading then was. No call tells
//! it: `WHvX64RegisterTscVirtualOffset` reads as 0 whatever it is and refuses to be written, and
//! so does the offset an exit for `rdtsc` gives (Windows 11 build 26300). But what is written to
//! TSC_ADJUST moves the counter by exactly that much.
//!
//! So the offset is held between two bounds, from what must come before what ([`ask`]): a thread
//! of the host reads its counter and asks, the compartment's code reads its own and answers, and
//! the thread reads again. With both on neighbouring processors the bounds are 50 to 250 ns apart
//! after a few dozen questions, which take some 10 us. The counter is then moved back by the
//! upper bound, so it is never before the host's and behind it by no more than the bounds are
//! apart. That is what [`Counter::slack`] covers.
//!
//! The counters of the computer's own processors are not equal either: up to 90 ns apart, and now
//! and then a processor is seen to read an earlier time than another did before it, by some 20
//! ns (Core Ultra 9 185H). The slack has [`APART`] for that.

use super::Counter;
use core::arch::x86_64::{__cpuid, __rdtscp, _mm_lfence, _rdtsc};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::System::Hypervisor::{
    WHvCapabilityCodeProcessorClockFrequency, WHvCapabilityCodeProcessorFeatures, WHvGetCapability,
    WHV_CAPABILITY_CODE,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessorNumber, GetCurrentThread, SetThreadAffinityMask,
};

/// How far the bounds of a compartment's offset may be apart, in nanoseconds.
const BOUNDS: u64 = 256;
/// What the slack has beside that for the computer's own processors, in nanoseconds: three times
/// what one of them was seen to be before another. It counts at each end of a bound and when the
/// time is read.
const APART: u64 = 64;

/// The page of the system's own data that every program sees, and where two of its values are, as
/// `KUSER_SHARED_DATA` in the driver kit's headers has them.
const SHARED: usize = 0x7FFE_0000;
/// How long the computer slept since it started, in units of 100 ns (`InterruptTimeBias`).
const SLEPT: usize = SHARED + 0x3B0;
/// Whether Windows reads its own performance counter from the time stamp counter, in bit 0
/// (`QpcBypassEnabled`).
const TRUSTED: usize = SHARED + 0x3C6;

/// Bit 38 of the features the hypervisor gives a partition: `rdtscp`.
const RDTSCP: u64 = 1 << 38;

fn capability(code: WHV_CAPABILITY_CODE) -> Option<u64> {
    let mut value = 0u64;
    let mut written = 0u32;
    // SAFETY: the buffer is as long as the call is told.
    let result = unsafe {
        WHvGetCapability(
            code,
            (&mut value as *mut u64).cast(),
            size_of::<u64>() as u32,
            &mut written,
        )
    };
    (result >= 0 && written as usize == size_of::<u64>()).then_some(value)
}

/// The counter, when the processor says it counts evenly whatever the processor does (in a
/// virtual machine, the hypervisor below says so), Windows itself keeps the time with it, and a
/// compartment can read it with what the processor says beside it. That does not change while
/// the computer runs, so it is asked once.
pub(super) fn counter() -> Option<Counter> {
    static COUNTER: OnceLock<Option<Counter>> = OnceLock::new();
    *COUNTER.get_or_init(|| {
        let last = __cpuid(0x8000_0000).eax;
        let even = last >= 0x8000_0007 && __cpuid(0x8000_0007).edx & (1 << 8) != 0;
        let beside = __cpuid(0x8000_0001).edx & (1 << 27) != 0;
        // SAFETY: every program can read the page, and a byte is read whole.
        let trusted = unsafe { (TRUSTED as *const u8).read_volatile() } & 1 != 0;
        if !(even && beside && trusted) {
            return None;
        }
        if capability(WHvCapabilityCodeProcessorFeatures)? & RDTSCP == 0 {
            return None;
        }
        let frequency = capability(WHvCapabilityCodeProcessorClockFrequency)?;
        (frequency != 0).then_some(Counter {
            frequency,
            slack: counts(frequency, BOUNDS + APART),
            epoch,
            // SAFETY: the instruction reads a counter and nothing else.
            now: || unsafe { _rdtsc() },
        })
    })
}

/// How many counts `nanoseconds` are.
fn counts(frequency: u64, nanoseconds: u64) -> u64 {
    (u128::from(frequency) * u128::from(nanoseconds) / 1_000_000_000) as u64
}

/// Another number after each sleep, and never 0.
pub(crate) fn epoch() -> u32 {
    // SAFETY: every program can read the page, and the aligned value is read whole.
    unsafe { (SLEPT as *const u64).read_volatile() as u32 | 1 }
}

/// What the two sides of [`ask`] write, each in a cache line of its own.
#[repr(C, align(4096))]
pub(crate) struct Line {
    /// The code the compartment runs ([`ANSWERS`]).
    code: [u8; ASKED],
    /// The number of the question. [`OVER`] ends it.
    asked: AtomicU32,
    _asked: [u8; 60],
    /// The number of the question that is answered, and the compartment's counter for it.
    answered: AtomicU32,
    _answered: u32,
    counter: AtomicU64,
    _rest: [u8; 4096 - ASKED - 80],
}

const ASKED: usize = 0x400;
const OVER: u32 = u32::MAX;

/// What the compartment runs, in real mode with the line at address 0, so that it needs nothing
/// else in the compartment:
///
/// ```text
///         xor  ebx, ebx
/// again:  cmp  ebx, [0x400]
///         je   again
///         mov  ebx, [0x400]
///         rdtscp                  ; after the question was seen
///         mov  [0x448], eax
///         mov  [0x44c], edx
///         mov  [0x440], ebx
///         cmp  ebx, -1
///         jne  again
///         hlt
/// ```
const ANSWERS: [u8; 39] = [
    0x66, 0x31, 0xDB, 0x66, 0x3B, 0x1E, 0x00, 0x04, 0x74, 0xF9, 0x66, 0x8B, 0x1E, 0x00, 0x04, 0x0F,
    0x01, 0xF9, 0x66, 0xA3, 0x48, 0x04, 0x66, 0x89, 0x16, 0x4C, 0x04, 0x66, 0x89, 0x1E, 0x40, 0x04,
    0x66, 0x83, 0xFB, 0xFF, 0x75, 0xDD, 0xF4,
];

impl Line {
    pub(crate) fn new() -> Box<Line> {
        let mut code = [0; ASKED];
        code[..ANSWERS.len()].copy_from_slice(&ANSWERS);
        Box::new(Line {
            code,
            asked: AtomicU32::new(0),
            _asked: [0; 60],
            answered: AtomicU32::new(0),
            _answered: 0,
            counter: AtomicU64::new(0),
            _rest: [0; 4096 - ASKED - 80],
        })
    }
}

/// What a compartment's counter has more than the host's, at the least and at the most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub low: i64,
    pub high: i64,
}

impl Bounds {
    const NONE: Bounds = Bounds {
        low: i64::MIN,
        high: i64::MAX,
    };

    /// One question: the host's counter `before` it was asked and `after` it was answered, and
    /// the compartment's in between.
    fn hold(&mut self, before: u64, between: u64, after: u64) {
        self.low = self.low.max(between.wrapping_sub(after) as i64);
        self.high = self.high.min(between.wrapping_sub(before) as i64);
    }

    /// Whether they are near enough. Bounds that cross are: the computer's own processors differ
    /// by that much, which the slack has room for.
    fn near(&self, most: u64) -> bool {
        self.low.checked_sub(self.high).is_some_and(|by| by >= 0)
            || self
                .high
                .checked_sub(self.low)
                .is_some_and(|by| by as u64 <= most)
    }
}

/// How many questions are asked of one place, and how long one may stay without an answer, in
/// counts: far longer than an answer takes, and shorter than anybody notices when the other side
/// does not run.
const QUESTIONS: u32 = 64;
const PATIENCE: u64 = 1 << 22;

/// Asks what `line`'s other side runs. `None` when it does not answer.
fn ask(line: &Line, from: &mut u32, bounds: &mut Bounds) -> Option<()> {
    for _ in 0..QUESTIONS {
        *from += 1;
        // SAFETY: the instructions read a counter and order loads, which every x86-64 processor
        // that `counter` trusts has.
        let before = unsafe {
            _mm_lfence();
            let now = _rdtsc();
            _mm_lfence();
            now
        };
        line.asked.store(*from, Ordering::Release);
        while line.answered.load(Ordering::Acquire) != *from {
            // SAFETY: as above.
            if unsafe { _rdtsc() }.wrapping_sub(before) > PATIENCE {
                return None;
            }
        }
        // SAFETY: as above. It is read after the answer was seen.
        let after = unsafe { __rdtscp(&mut 0) };
        bounds.hold(before, line.counter.load(Ordering::Relaxed), after);
    }
    Some(())
}

/// Has the calling thread run on `processor` of its group alone, until this goes. A thread that
/// may not run there stays where it was.
struct Placed(usize);

impl Placed {
    fn on(processor: u32) -> Self {
        // SAFETY: the call takes the calling thread and a set of processors.
        Placed(unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << processor) })
    }
}

impl Drop for Placed {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: the set the call before gave back.
            unsafe { SetThreadAffinityMask(GetCurrentThread(), self.0) };
        }
    }
}

/// How often the two sides are placed on other processors before they are given up.
const PLACES: u32 = 4;

/// By how much a compartment's counter is to be moved so that it is never before the host's, and
/// behind it by no more than the slack covers. `None` when that could not be found out: a
/// computer with one processor, or one whose processors are too far apart.
///
/// `answers` runs the code of `line` in the compartment until it halts, on the calling thread,
/// and says whether it did.
pub(crate) fn difference(
    counter: &Counter,
    line: &Line,
    mut answers: impl FnMut() -> bool,
) -> Option<i64> {
    // SAFETY: the call takes nothing.
    let here = unsafe { GetCurrentProcessorNumber() };
    let most = counts(counter.frequency, BOUNDS);
    let count = std::thread::available_parallelism().map_or(1, |count| count.get() as u32);
    if count < 2 {
        return None;
    }
    // Other processors of the thread's group, two further each time: neighbours by number are
    // the two halves of a core, or share a cache.
    let places = count.min(usize::BITS);
    for place in 0..PLACES {
        let own = (here + 2 * place) % places;
        let _placed = Placed::on(own);
        line.asked.store(0, Ordering::Relaxed);
        line.answered.store(0, Ordering::Relaxed);
        let bounds = std::thread::scope(|scope| {
            // Without the other side the code would wait for its questions for ever.
            let asking = std::thread::Builder::new().spawn_scoped(scope, || {
                let _placed = Placed::on((own ^ 1) % places);
                let (mut from, mut bounds) = (0, Bounds::NONE);
                let answered = ask(line, &mut from, &mut bounds);
                line.asked.store(OVER, Ordering::Release);
                answered.map(|()| bounds)
            });
            let asking = asking.ok()?;
            let halted = answers();
            asking.join().ok().flatten().filter(|_| halted)
        });
        if let Some(bounds) = bounds.filter(|bounds| bounds.near(most)) {
            return Some(-bounds.high);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_what_came_between_two_readings_bounds_the_offset() {
        // A counter that is 1000 behind, read 30 and 50 counts after the question, which take
        // 100 and 90 counts.
        let mut bounds = Bounds::NONE;
        bounds.hold(5_000, 4_030, 5_100);
        assert_eq!(
            bounds,
            Bounds {
                low: -1_070,
                high: -970
            }
        );
        bounds.hold(9_000, 8_050, 9_090);
        assert_eq!(
            bounds,
            Bounds {
                low: -1_040,
                high: -970
            }
        );
        assert!(bounds.near(70) && !bounds.near(69));
        assert!(!Bounds::NONE.near(u64::MAX >> 1));
    }

    #[test]
    fn fr49_the_line_is_where_the_code_looks_for_it() {
        assert_eq!(size_of::<Line>(), 4096);
        assert_eq!(std::mem::offset_of!(Line, asked), 0x400);
        assert_eq!(std::mem::offset_of!(Line, answered), 0x440);
        assert_eq!(std::mem::offset_of!(Line, counter), 0x448);
        // The jump back is to the comparison, behind the first instruction.
        let jump = ANSWERS.len() - 1;
        assert_eq!(jump as i32 + i32::from(ANSWERS[jump - 1] as i8), 3);
        assert_eq!(10 + i32::from(ANSWERS[9] as i8), 3);
    }

    #[test]
    fn fr49_the_epoch_is_the_same_until_the_computer_sleeps() {
        assert_ne!(epoch(), 0);
        assert_eq!(epoch(), epoch());
    }
}
