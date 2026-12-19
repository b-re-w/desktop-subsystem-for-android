//! Noticing a guest compositor that never comes back after a GPU reset, and restarting
//! the guest when it does not.
//!
//! A GPU reset loses every graphics device on the GPU, the guest's included. The renderer
//! makes its own device again, and the guest's compositor is meant to build
//! its GPU context again once the renderer answers. When it does not, nothing in the guest
//! ever draws again: every task window stays empty, and so does the window of every app
//! opened after it, until the guest is restarted. On one PC that lasted twelve hours, with the
//! compositor saying every few seconds that it had no EGL context yet after the loss.
//!
//! The host cannot read the guest compositor's log, but it sees what that failure does: after
//! the reset no task window gets a frame. [`FrameStall`] follows the GPU resets the window
//! manager learns of (its own device's, and the renderer's `DeviceState`), the task windows
//! that are shown, and a count of the frames that reached any task window. A frame in any
//! window after the reset says the compositor draws again, and the watch ends. When instead
//! a window that is shown (one open through the reset, or one opened since, as an app started
//! by the user) has waited [`STALL_AFTER`] without a single frame in any window, the guest's
//! compositor is taken not to recover: [`FrameStall::tick`] says so once, and the window
//! manager restarts the guest, opens the apps that had windows again, and tells the user. The time counts from the latest GPU event, so a renderer
//! that takes long to make its device again (24 s has been seen) is not mistaken for a guest
//! that does not recover.
//!
//! Restarting the guest starts all of it fresh: its compositor, the apps and the graphics
//! streams, which is what brought the frames back on that PC. A guest that stalls
//! again and again would be restarted for ever, so the guest is restarted at most
//! [`RESTARTS`] times in [`RESTART_WINDOW`]; past that the user is told to restart it.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long a shown task window may go without a frame in any window, after a GPU reset,
/// before the guest's compositor is taken not to recover.
pub const STALL_AFTER: Duration = Duration::from_secs(30);

/// How many times the guest is restarted for a stalled compositor in [`RESTART_WINDOW`].
pub const RESTARTS: usize = 2;

/// The time the restarts are counted over.
pub const RESTART_WINDOW: Duration = Duration::from_secs(60 * 60);

/// The guest's compositor did not recover from a GPU reset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stall {
    /// How long ago the last GPU reset was.
    pub since_reset: Duration,
    /// The shown task windows that waited for a frame, in task ID order.
    pub windows: Vec<i32>,
    /// How long the longest of them waited.
    pub waited: Duration,
    /// Whether the guest is restarted for it: false once it has been restarted [`RESTARTS`]
    /// times in [`RESTART_WINDOW`].
    pub restart: bool,
}

impl Stall {
    /// Why, in words for the log, which call the guest `guest`.
    pub fn reason(&self, guest: &str) -> String {
        let windows = self
            .windows
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let what = if self.restart {
            format!("{guest} is restarted so its apps draw again")
        } else {
            format!(
                "{guest} was restarted for this {RESTARTS} times in the last {} minutes \
                 already, so it is left as it is",
                RESTART_WINDOW.as_secs() / 60
            )
        };
        format!(
            "the guest's compositor did not recover from the GPU reset {} s ago: no task window \
             has had a frame since, and shown task window(s) {windows} waited {} s for one; {what}",
            self.since_reset.as_secs(),
            self.waited.as_secs()
        )
    }
}

/// The GPU resets whose frames have not come back yet, and the windows that wait for them.
#[derive(Debug, Default)]
pub struct FrameStall {
    /// The last GPU event with no frame in any task window since, and the count of frames
    /// then.
    reset: Option<(Instant, u64)>,
    /// Since when each shown task window has been shown, while frames are waited for.
    shown_since: BTreeMap<i32, Instant>,
    /// Whether the windows were looked at since the last GPU event: a window shown at the
    /// first look after it was shown at the event.
    looked: bool,
    /// When the guest was restarted for a stall lately.
    restarts: Vec<Instant>,
}

impl FrameStall {
    pub fn new() -> FrameStall {
        FrameStall::default()
    }

    /// The GPU was reset at `now`, or the renderer found its device lost or made it again,
    /// with `frames` frames shown in task windows so far. Each event starts the wait again:
    /// the guest cannot draw before the renderer has its device back.
    pub fn gpu_reset(&mut self, now: Instant, frames: u64) {
        self.reset = Some((now, frames));
        self.looked = false;
    }

    /// Whether frames are waited for after a GPU reset.
    pub fn waiting(&self) -> bool {
        self.reset.is_some()
    }

    /// Looks at the windows at `now`: `shown` are the task windows shown now (open and not
    /// minimized), `frames` the count of frames shown in task windows so far. Says once when
    /// the guest's compositor did not recover; a frame in any window ends the watch.
    pub fn tick(&mut self, now: Instant, shown: &[i32], frames: u64) -> Option<Stall> {
        let Some((reset_at, seen)) = self.reset else {
            self.shown_since.clear();
            return None;
        };
        if frames != seen {
            // The guest draws again.
            self.reset = None;
            self.shown_since.clear();
            return None;
        }
        self.shown_since
            .retain(|task_id, _| shown.contains(task_id));
        // A window not seen before was shown at the event, at the first look after it, or
        // since the last look otherwise.
        let since = if self.looked { now } else { reset_at };
        self.looked = true;
        for task_id in shown {
            self.shown_since.entry(*task_id).or_insert(since);
        }
        let waited = |since: &Instant| now.saturating_duration_since((*since).max(reset_at));
        let longest = self.shown_since.values().map(waited).max()?;
        if longest < STALL_AFTER {
            return None;
        }
        let windows = self.shown_since.keys().copied().collect();
        self.reset = None;
        self.shown_since.clear();
        self.restarts
            .retain(|at| now.saturating_duration_since(*at) < RESTART_WINDOW);
        let restart = self.restarts.len() < RESTARTS;
        if restart {
            self.restarts.push(now);
        }
        Some(Stall {
            since_reset: now.saturating_duration_since(reset_at),
            windows,
            waited: longest,
            restart,
        })
    }

    /// When [`tick`](Self::tick) is due next if no event comes: the GPU event itself, until
    /// the windows were looked at after it, then the time the longest waiting shown window
    /// reaches [`STALL_AFTER`]. `None` outside a watch, and while no shown window waits: a
    /// window shown later is an event, and the look after it starts its wait.
    pub fn next_due(&self) -> Option<Instant> {
        let (reset_at, _) = self.reset?;
        if !self.looked {
            return Some(reset_at);
        }
        self.shown_since
            .values()
            .map(|since| (*since).max(reset_at) + STALL_AFTER)
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn nfr3_a_stall_watch_is_due_at_the_reset_and_then_only_when_a_window_has_waited_its_time() {
        let start = Instant::now();
        let mut watch = FrameStall::new();
        assert_eq!(watch.next_due(), None, "no reset, nothing waits");
        watch.gpu_reset(start, 120);
        assert_eq!(
            watch.next_due(),
            Some(start),
            "the first look after the reset"
        );
        // No window is shown: nothing is due until one is, which is an event.
        assert!(watch.tick(after(start, 1), &[], 120).is_none());
        assert_eq!(watch.next_due(), None);
        // A window shown at a later look waits from that look.
        assert!(watch.tick(after(start, 5), &[4], 120).is_none());
        assert_eq!(watch.next_due(), Some(after(start, 5) + STALL_AFTER));
        // A frame ends the watch at that look, and nothing is due after it.
        assert!(watch.tick(after(start, 35), &[4], 121).is_none());
        assert_eq!(watch.next_due(), None);
    }

    #[test]
    fn nfr5_a_frame_in_any_window_after_the_reset_is_a_recovered_compositor() {
        let start = Instant::now();
        let mut watch = FrameStall::new();
        watch.gpu_reset(start, 120);
        assert!(watch.tick(after(start, 20), &[4, 7], 120).is_none());
        // Window 7's app draws again; window 4's app has nothing new to show.
        assert!(watch.tick(after(start, 25), &[4, 7], 121).is_none());
        assert!(!watch.waiting());
        assert!(watch.tick(after(start, 600), &[4, 7], 121).is_none());
    }

    #[test]
    fn nfr5_the_wait_counts_from_the_renderers_new_device_not_from_the_loss() {
        // The renderer took 24 s to make its device again on a PC; the guest cannot draw
        // before that.
        let start = Instant::now();
        let mut watch = FrameStall::new();
        watch.gpu_reset(start, 10);
        assert!(watch.tick(after(start, 20), &[3], 10).is_none());
        watch.gpu_reset(after(start, 24), 10);
        assert!(watch.tick(after(start, 40), &[3], 10).is_none());
        assert!(watch.tick(after(start, 53), &[3], 10).is_none());
        assert!(watch.tick(after(start, 55), &[3], 10).is_some());
    }

    #[test]
    fn nfr5_an_app_opened_long_after_the_reset_that_gets_no_frame_is_a_stall_too() {
        // On the PC, every app opened in the twelve hours after the reset showed nothing.
        let start = Instant::now();
        let mut watch = FrameStall::new();
        watch.gpu_reset(start, 50);
        // No window is shown for an hour: nothing is waited for.
        for minute in 1..=60 {
            assert!(watch.tick(after(start, minute * 60), &[], 50).is_none());
        }
        assert!(watch.waiting());
        // The user opens an app at 3600 s; its window waits from then on.
        assert!(watch.tick(after(start, 3601), &[12], 50).is_none());
        assert!(watch.tick(after(start, 3620), &[12], 50).is_none());
        let stall = watch.tick(after(start, 3632), &[12], 50).unwrap();
        assert_eq!(stall.windows, vec![12]);
        assert!(stall.since_reset >= Duration::from_secs(3600));
    }

    #[test]
    fn nfr5_a_minimized_window_does_not_wait_for_frames() {
        let start = Instant::now();
        let mut watch = FrameStall::new();
        watch.gpu_reset(start, 5);
        assert!(watch.tick(after(start, 10), &[2], 5).is_none());
        // Window 2 is minimized at 20 s and shown again at 40 s: it waits from 40 s.
        assert!(watch.tick(after(start, 20), &[], 5).is_none());
        assert!(watch.tick(after(start, 40), &[2], 5).is_none());
        assert!(watch.tick(after(start, 65), &[2], 5).is_none());
        assert!(watch.tick(after(start, 71), &[2], 5).is_some());
    }

    #[test]
    fn nfr5_a_window_shown_at_the_reset_waits_from_the_reset() {
        let start = Instant::now();
        let mut watch = FrameStall::new();
        watch.gpu_reset(start, 0);
        // The first look after the reset finds the window shown: it was shown at the reset.
        let stall = watch.tick(after(start, 31), &[4], 0).unwrap();
        assert!(stall.waited >= STALL_AFTER);
    }

    #[test]
    fn nfr5_without_a_reset_nothing_is_watched() {
        let start = Instant::now();
        let mut watch = FrameStall::new();
        assert!(watch.tick(after(start, 120), &[1, 2], 0).is_none());
        assert!(!watch.waiting());
    }
}
