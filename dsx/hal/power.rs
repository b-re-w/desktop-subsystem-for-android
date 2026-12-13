//! The host computer's power, as the guests see it: AC or battery, the charge, battery saver,
//! the host's sleep and wake, and the host running short of memory.
//!
//! A guest has no battery of its own. The host reads its own power through the platform and
//! hands each reading to the subsystem's [`PowerReports`], which passes it on to every running
//! guest: there it is the device's battery, its battery saver, its sleep and its memory
//! pressure.
//!
//! Nothing here names a host operating system API. Each host reads its power in its own
//! adapter (`host`).

// Each host's power: how it reads its battery, its sleep and its memory, and hears them
// change.
#[cfg(windows)]
#[path = "power.mingw.rs"]
pub mod host;
#[cfg(target_os = "linux")]
#[path = "power.linux.rs"]
pub mod host;
#[cfg(target_os = "macos")]
#[path = "power.macos.rs"]
pub mod host;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use dsx_protocol::control;

/// The host's power at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerState {
    /// Whether the host runs on AC power; false while it runs on its battery.
    pub ac_online: bool,
    /// Whether the host has a battery.
    pub battery_present: bool,
    /// The battery's charge, from 0 to 100.
    pub battery_percent: u8,
    /// Whether the battery is charging.
    pub charging: bool,
    /// Whether the host's battery saver is on.
    pub power_saver: bool,
}

impl PowerState {
    /// A host without a battery: a full battery on AC power, as the guest is told.
    pub const MAINS_ONLY: PowerState = PowerState {
        ac_online: true,
        battery_present: false,
        battery_percent: 100,
        charging: false,
        power_saver: false,
    };

    /// The control message that carries this state.
    pub fn to_control(&self) -> control::PowerState {
        control::PowerState {
            ac_online: self.ac_online,
            battery_present: self.battery_present,
            battery_percent: u32::from(self.battery_percent.min(100)),
            charging: self.charging,
            power_saver: self.power_saver,
        }
    }
}

/// The platform's own signals about the host's memory, which it waits on. Each is set while
/// its condition holds, and the two never hold at once: there is a gap between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemorySignal {
    /// The host's memory is low, by the platform's own measure.
    Low,
    /// The host's memory is plentiful again, by the platform's own measure.
    High,
}

/// Why the platform's memory wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryWake {
    /// The signal it waited on is set.
    Signaled(MemorySignal),
    /// The subsystem changed how much memory it uses: one of its memory moments.
    Moment,
    /// Something else woke a thread that may read the memory while it is awake anyway, such as
    /// a power notification.
    Other,
}

/// Where the host's memory comes from: the platform's reading, and its wait for the next
/// reason to read it.
pub trait HostMemorySource {
    /// Waits, with no time limit, until `watching` is set, a memory moment or another wake
    /// comes; `None` once the follow is to end.
    fn wait(&self, watching: MemorySignal) -> Option<MemoryWake>;
    /// The host's physical memory, total and available, in KiB, or `None` when the platform
    /// cannot say.
    fn read(&self) -> Option<(u64, u64)>;
}

/// What the host's platform says about its sleep, from its suspend and resume notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepEvent {
    /// The host is about to sleep, hibernate or enter modern standby's sleep.
    Sleeping,
    /// The host woke.
    Woke,
}

/// How long the host's sleep waits for the guests to put their data on disk. A host's suspend
/// notification gives its programs only a short time, and a sleep that a person asked for
/// must not wait on a guest that does not answer.
pub const SLEEP_WAIT: Duration = Duration::from_secs(2);

/// Where a host's adapter hands what it reads of the host's power: the subsystem's hub, which
/// passes it on to every running guest.
pub trait PowerReports: Send + Sync {
    /// The host's power now. Only a change goes further.
    fn update(&self, state: PowerState);
    /// Whether the host is short of memory now. Only a change goes further.
    fn update_memory(&self, low: bool);
    /// The host is about to sleep, or woke. Before a sleep, returns once every guest has put its
    /// data on disk or the subsystem stopped waiting; true when every guest answered (always on
    /// waking).
    fn on_sleep_event(&self, event: SleepEvent) -> bool;
    /// What the platform does from now on at each moment the subsystem changes how much of the
    /// host's memory it uses: `hook` asks for a reading of the host's memory, without waiting
    /// for it.
    fn on_memory_moment(&self, hook: Box<dyn Fn() + Send + Sync>);
}

/// Says from the host's physical memory whether the host is short of it, with a margin so a
/// host near the line does not flip back and forth: short once less than [`LOW_PERCENT`] of
/// its memory is available, and no longer short once [`CLEAR_PERCENT`] is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryPressure {
    low: bool,
}

/// Below this share of physical memory available, in percent, the host is short of memory.
pub const LOW_PERCENT: u64 = 10;
/// At or above this share of physical memory available, in percent, it no longer is.
pub const CLEAR_PERCENT: u64 = 20;

impl MemoryPressure {
    pub fn new() -> MemoryPressure {
        MemoryPressure::default()
    }

    /// Takes in the host's memory now, both in KiB, and says whether the host is short of it.
    /// A total of zero (unknown) changes nothing.
    pub fn update(&mut self, total_kb: u64, available_kb: u64) -> bool {
        if total_kb == 0 {
            return self.low;
        }
        let percent = available_kb.saturating_mul(100) / total_kb;
        if self.low {
            self.low = percent < CLEAR_PERCENT;
        } else {
            self.low = percent < LOW_PERCENT;
        }
        self.low
    }

    pub fn low(&self) -> bool {
        self.low
    }

    /// Takes in the host's memory now (both in KiB), logs when the host turns short of it or
    /// stops being short, and hands the answer to `reports`.
    pub fn observe(
        &mut self,
        reports: &dyn PowerReports,
        total_kb: u64,
        available_kb: u64,
    ) -> bool {
        let was_low = self.low;
        let low = self.update(total_kb, available_kb);
        if low != was_low {
            eprintln!("{}", Self::change_line(total_kb, available_kb, low));
        }
        reports.update_memory(low);
        low
    }

    /// The log line for the host turning short of memory (`low`) or no longer short.
    pub fn change_line(total_kb: u64, available_kb: u64, low: bool) -> String {
        format!(
            "host memory: {} MiB of {} MiB available, {}",
            available_kb / 1024,
            total_kb / 1024,
            if low { "short" } else { "no longer short" }
        )
    }
}

/// A wake for another reason reads the host's memory at most this often. Such a wake comes for
/// something else, and the memory rides along; it is never a reason of its own to read it.
pub const OTHER_WAKE_READ_GAP: Duration = Duration::from_secs(10);

/// When the host's memory is read, and which of the platform's signals to wait on next.
///
/// A set signal stays set while its condition holds, so after reading at the low signal the
/// wait turns to the high one, and back after that: waiting on a signal that is already set
/// would wake at once, again and again. The two never hold at once, so the turns never spin.
/// While the wait is on the high signal the host is short of memory by the platform's measure,
/// which is well below [`LOW_PERCENT`]; it cannot reach [`CLEAR_PERCENT`] without the high
/// signal being set, so nothing is missed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryReads {
    watching: MemorySignal,
    last_read: Option<Instant>,
}

impl Default for MemoryReads {
    fn default() -> MemoryReads {
        MemoryReads::new()
    }
}

impl MemoryReads {
    pub fn new() -> MemoryReads {
        MemoryReads {
            watching: MemorySignal::Low,
            last_read: None,
        }
    }

    /// The signal to wait on next.
    pub fn watching(&self) -> MemorySignal {
        self.watching
    }

    /// Takes in why the wait ended, at `now`, and says whether to read the memory now.
    pub fn woke(&mut self, wake: MemoryWake, now: Instant) -> bool {
        let read = match wake {
            MemoryWake::Signaled(MemorySignal::Low) => {
                self.watching = MemorySignal::High;
                true
            }
            MemoryWake::Signaled(MemorySignal::High) => {
                self.watching = MemorySignal::Low;
                true
            }
            MemoryWake::Moment => true,
            MemoryWake::Other => self
                .last_read
                .is_none_or(|at| now.saturating_duration_since(at) >= OTHER_WAKE_READ_GAP),
        };
        if read {
            self.last_read = Some(now);
        }
        read
    }
}

/// The host's memory as followed so far: whether it is short ([`MemoryPressure`]) and when to
/// read it next ([`MemoryReads`]). Shared by the thread that waits and by threads that wake
/// for something else ([`MemoryWake::Other`]), so they read in turn.
#[derive(Debug, Default)]
pub struct MemoryFollow {
    state: Mutex<(MemoryPressure, MemoryReads)>,
}

impl MemoryFollow {
    pub fn new() -> MemoryFollow {
        MemoryFollow::default()
    }

    /// The signal to wait on next.
    pub fn watching(&self) -> MemorySignal {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .watching()
    }

    /// Takes in why a thread woke, and when the rule says so reads the memory with `read` and
    /// hands the answer to `reports`. Returns whether it read.
    pub fn woke(
        &self,
        reports: &dyn PowerReports,
        wake: MemoryWake,
        now: Instant,
        read: impl FnOnce() -> Option<(u64, u64)>,
    ) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.1.woke(wake, now) {
            return false;
        }
        if let Some((total_kb, available_kb)) = read() {
            state.0.observe(reports, total_kb, available_kb);
        }
        true
    }
}

/// Follows the host's memory for `reports` until `source` says to end: reads it once at the
/// start, then only when [`MemoryReads`] says to, after each wait. The wait has no time limit,
/// so the thread sleeps while nothing happens.
pub fn follow_memory(
    reports: &dyn PowerReports,
    follow: &MemoryFollow,
    source: &dyn HostMemorySource,
) {
    // The memory as it is now, as the start is a moment of its own.
    follow.woke(reports, MemoryWake::Moment, Instant::now(), || {
        source.read()
    });
    while let Some(wake) = source.wait(follow.watching()) {
        follow.woke(reports, wake, Instant::now(), || source.read());
    }
}

/// A [`PowerReports`] for tests: it records what it was told.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct RecordedReports {
    pub(crate) power: Mutex<Option<PowerState>>,
    pub(crate) memory_low: Mutex<bool>,
    pub(crate) sleep_events: Mutex<Vec<SleepEvent>>,
}

#[cfg(test)]
impl RecordedReports {
    pub(crate) fn memory_low(&self) -> bool {
        *self.memory_low.lock().unwrap()
    }
}

#[cfg(test)]
impl PowerReports for RecordedReports {
    fn update(&self, state: PowerState) {
        *self.power.lock().unwrap() = Some(state);
    }

    fn update_memory(&self, low: bool) {
        *self.memory_low.lock().unwrap() = low;
    }

    fn on_sleep_event(&self, event: SleepEvent) -> bool {
        self.sleep_events.lock().unwrap().push(event);
        true
    }

    fn on_memory_moment(&self, _hook: Box<dyn Fn() + Send + Sync>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_memory_turns_short_below_ten_percent_and_clears_at_twenty() {
        let reports = RecordedReports::default();
        let mut pressure = MemoryPressure::new();
        assert!(!pressure.observe(&reports, 1000, 500));
        assert!(pressure.observe(&reports, 1000, 99));
        assert!(pressure.observe(&reports, 1000, 199));
        assert!(!pressure.observe(&reports, 1000, 200));
    }

    /// A platform whose waits end as `wakes` says, in turn, and whose memory reads as
    /// `readings` says, in turn (total 1000 KiB, so each reading is the available share in
    /// tenths of a percent). It records the signal each wait was on and how often it read.
    struct FakeSource {
        wakes: Mutex<std::collections::VecDeque<MemoryWake>>,
        readings: Mutex<std::collections::VecDeque<u64>>,
        waited_on: Mutex<Vec<MemorySignal>>,
        reads: Mutex<usize>,
    }

    impl FakeSource {
        fn new(wakes: &[MemoryWake], readings: &[u64]) -> FakeSource {
            FakeSource {
                wakes: Mutex::new(wakes.iter().copied().collect()),
                readings: Mutex::new(readings.iter().copied().collect()),
                waited_on: Mutex::new(Vec::new()),
                reads: Mutex::new(0),
            }
        }
    }

    impl HostMemorySource for FakeSource {
        fn wait(&self, watching: MemorySignal) -> Option<MemoryWake> {
            self.waited_on.lock().unwrap().push(watching);
            self.wakes.lock().unwrap().pop_front()
        }

        fn read(&self) -> Option<(u64, u64)> {
            *self.reads.lock().unwrap() += 1;
            let available = self.readings.lock().unwrap().pop_front()?;
            Some((1000, available))
        }
    }

    #[test]
    fn nfr2_a_low_signal_reports_short_without_a_timer() {
        let reports = RecordedReports::default();
        // Plenty at the start; the platform's low signal comes with 5% available.
        let source = FakeSource::new(&[MemoryWake::Signaled(MemorySignal::Low)], &[500, 50]);
        follow_memory(&reports, &MemoryFollow::new(), &source);
        assert!(reports.memory_low());
        assert_eq!(
            *source.reads.lock().unwrap(),
            2,
            "once at the start, once at the signal"
        );
        // After the low signal the wait turns to the high one, so a low signal that stays set
        // does not wake the thread again and again.
        assert_eq!(
            *source.waited_on.lock().unwrap(),
            [MemorySignal::Low, MemorySignal::High]
        );
    }

    #[test]
    fn nfr2_reaching_twenty_percent_at_the_next_event_clears() {
        let reports = RecordedReports::default();
        let source = FakeSource::new(
            &[
                MemoryWake::Signaled(MemorySignal::Low),
                // An app closes: 15% is not yet enough.
                MemoryWake::Moment,
                // Another closes: 20% is.
                MemoryWake::Moment,
            ],
            &[500, 50, 150, 200],
        );
        let follow = MemoryFollow::new();
        follow_memory(&reports, &follow, &source);
        assert!(!reports.memory_low());
        assert_eq!(*source.reads.lock().unwrap(), 4);
        // A moment does not turn the wait back to the low signal, which may still be set.
        assert_eq!(
            *source.waited_on.lock().unwrap(),
            [
                MemorySignal::Low,
                MemorySignal::High,
                MemorySignal::High,
                MemorySignal::High
            ]
        );
    }

    #[test]
    fn nfr2_the_high_signal_turns_the_wait_back_to_the_low_one() {
        let mut reads = MemoryReads::new();
        let now = Instant::now();
        assert_eq!(reads.watching(), MemorySignal::Low);
        assert!(reads.woke(MemoryWake::Signaled(MemorySignal::Low), now));
        assert_eq!(reads.watching(), MemorySignal::High);
        assert!(reads.woke(MemoryWake::Signaled(MemorySignal::High), now));
        assert_eq!(reads.watching(), MemorySignal::Low);
    }

    #[test]
    fn nfr2_no_reading_happens_on_a_timer() {
        // The wait has no time limit: the follow reads at its start and after each wake, and
        // never between them.
        let reports = RecordedReports::default();
        let source = FakeSource::new(&[MemoryWake::Moment, MemoryWake::Moment], &[500, 500, 500]);
        follow_memory(&reports, &MemoryFollow::new(), &source);
        assert_eq!(*source.reads.lock().unwrap(), 3);

        // A wake for something else reads at most once every ten seconds.
        let mut reads = MemoryReads::new();
        let start = Instant::now();
        assert!(reads.woke(MemoryWake::Other, start));
        assert!(!reads.woke(MemoryWake::Other, start + Duration::from_secs(1)));
        assert!(!reads.woke(MemoryWake::Other, start + Duration::from_secs(9)));
        assert!(reads.woke(MemoryWake::Other, start + OTHER_WAKE_READ_GAP));
        // A moment always reads, and counts as the latest reading.
        let later = start + Duration::from_secs(30);
        assert!(reads.woke(MemoryWake::Moment, later));
        assert!(!reads.woke(MemoryWake::Other, later + Duration::from_secs(5)));
    }

    #[test]
    fn nfr2_a_wake_for_something_else_reads_through_the_shared_follow() {
        let reports = RecordedReports::default();
        let follow = MemoryFollow::new();
        let now = Instant::now();
        assert!(follow.woke(&reports, MemoryWake::Other, now, || Some((1000, 50))));
        assert!(reports.memory_low());
        let mut asked = false;
        assert!(!follow.woke(&reports, MemoryWake::Other, now, || {
            asked = true;
            Some((1000, 500))
        }));
        assert!(
            !asked,
            "nothing is read within ten seconds of the last reading"
        );
    }

    #[test]
    fn host_memory_change_line_names_the_sizes_in_mib() {
        assert_eq!(
            MemoryPressure::change_line(8 * 1024 * 1024, 512 * 1024, true),
            "host memory: 512 MiB of 8192 MiB available, short"
        );
        assert_eq!(
            MemoryPressure::change_line(2048, 1024, false),
            "host memory: 1 MiB of 2 MiB available, no longer short"
        );
    }
}
