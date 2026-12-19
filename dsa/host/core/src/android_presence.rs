//! Whether Android runs, as the host's own processes see it, and what they hold for it.
//!
//! The window manager keeps a graphics renderer process, Direct3D or Metal devices and their
//! caches, and the service keeps buffers, all of which only a running Android uses. While
//! Android is stopped (not dozing: a dozing Android still runs and opens apps at once) none of
//! that is needed, and the user expects the host to hold close to nothing.
//!
//! [`Presence`] is the one rule every host follows, fed with the session state the service
//! reports:
//!
//! - The renderer runs while Android runs, from the moment it starts (`Starting`, before the
//!   guest draws its first frame) until it has been stopped for [`STOP_LINGER`]. The linger
//!   keeps a restart of Android (stop, then start) from ending and starting the renderer.
//! - Where the guest's graphics connections wait for a renderer that is not there
//!   ([`Presence::rest_without_renderer`]), it also ends once Android has rested for
//!   [`REST_LINGER`]: dozing or frozen with its screen off, so with no window, and nothing in
//!   the guest has asked for graphics meanwhile ([`Presence::guest_asked`]). It starts again
//!   when the user opens an app ([`SharedPresence::task_event`]), with the first such
//!   connection, or as Android leaves its rest, whichever comes first.
//! - Once Android has been stopped that long, what was held for it is released, once per stop
//!   ([`Presence::release_due`]).
//! - A state that cannot be read (the service restarting, a call that failed) changes nothing:
//!   a running Android keeps its renderer through a moment without an answer.
//! - Before any state has been read, nothing runs: a window manager that starts while
//!   Android is stopped starts no renderer, except one probe ([`Presence::probe`]): the first
//!   renderer starts at once, so the window manager learns which GPU and which Vulkan it has
//!   and the service whether Android would have anything to draw on, and it ends as soon as
//!   it has started when Android is stopped.
//!
//! [`SharedPresence`] is the same rule shared between the threads that feed it and those that
//! follow it, and [`follow_in_background`] feeds it from the service on a thread of its own,
//! for a host whose window manager does not follow the status itself.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dsa_transport::Stop;

use crate::host_api::{HostApiClient, StatusNews};
use crate::session::SessionState;
use crate::tasks::TaskEvent;

/// How long Android stays stopped before the renderer ends and what was held for it is
/// released. A restart of Android stops and starts it within this time.
pub const STOP_LINGER: Duration = Duration::from_secs(10);

/// How long Android rests, with nothing asking for graphics, before the renderer ends. Opening
/// another app soon after the last window closed finds it still running.
pub const REST_LINGER: Duration = Duration::from_secs(60);

/// Where Android is, as far as the host's processes need to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No state has been read yet.
    Unknown,
    /// Android runs: starting, active, dozing, frozen, stalled or stopping.
    Running,
    /// Android runs and rests, where the renderer may end meanwhile. `asked` is when the rest
    /// began or the guest last asked for graphics.
    Resting { asked: Instant },
    /// Android is stopped, since `since`. `after_running` when it ran before in this process's
    /// life, so the renderer lingers.
    Stopped { since: Instant, after_running: bool },
}

/// Whether Android runs, and what follows from it for the host's processes.
#[derive(Debug, Clone)]
pub struct Presence {
    phase: Phase,
    released: bool,
    probing: bool,
    linger: Duration,
    /// Whether the renderer may end while Android rests.
    rests: bool,
    rest_linger: Duration,
    /// The last state read.
    state: Option<SessionState>,
}

impl Default for Presence {
    fn default() -> Self {
        Presence::new()
    }
}

/// Whether `state` is one in which Android runs (and may draw).
pub fn android_runs(state: SessionState) -> bool {
    !matches!(state, SessionState::Stopped)
}

impl Presence {
    /// Nothing known yet; the renderer lingers for [`STOP_LINGER`].
    pub fn new() -> Presence {
        Presence::with_linger(STOP_LINGER)
    }

    /// The same with another linger, for tests.
    pub fn with_linger(linger: Duration) -> Presence {
        Presence {
            phase: Phase::Unknown,
            released: false,
            probing: false,
            linger,
            rests: false,
            rest_linger: REST_LINGER,
            state: None,
        }
    }

    /// Takes the session state the service reported at `now`; `None` when it could not be
    /// read, which changes nothing.
    pub fn observe(&mut self, state: Option<SessionState>, now: Instant) {
        let Some(state) = state else {
            return;
        };
        self.state = Some(state);
        if android_runs(state) {
            let rests = self.rests && matches!(state, SessionState::Dozing | SessionState::Frozen);
            self.phase = match self.phase {
                Phase::Resting { asked } if rests => Phase::Resting { asked },
                _ if rests => Phase::Resting { asked: now },
                _ => Phase::Running,
            };
            self.released = false;
            return;
        }
        match self.phase {
            Phase::Stopped { .. } => {}
            Phase::Running | Phase::Resting { .. } => {
                self.phase = Phase::Stopped {
                    since: now,
                    after_running: true,
                }
            }
            Phase::Unknown => {
                self.phase = Phase::Stopped {
                    since: now,
                    after_running: false,
                }
            }
        }
    }

    /// Whether the renderer may end while Android rests, from `now` on. Only a host that keeps
    /// the guest's graphics connections for a renderer that is not there may say so: elsewhere
    /// the guest's programs would find nothing to draw with.
    pub fn rest_without_renderer(&mut self, may: bool, now: Instant) {
        if self.rests != may {
            self.rests = may;
            self.observe(self.state, now);
        }
    }

    /// The guest asked for graphics at `now`: one of its programs opened a connection. A
    /// renderer that ended for the rest is wanted again, and the rest begins anew.
    pub fn guest_asked(&mut self, now: Instant) {
        if let Phase::Resting { asked } = &mut self.phase {
            *asked = now;
        }
    }

    /// Wants one renderer whatever Android's state, until [`probe_done`](Self::probe_done).
    pub fn probe(&mut self) {
        self.probing = true;
    }

    /// The probe's renderer has started, or could not.
    pub fn probe_done(&mut self) {
        self.probing = false;
    }

    /// Whether the graphics renderer should run at `now`.
    pub fn renderer_wanted(&self, now: Instant) -> bool {
        if self.probing {
            return true;
        }
        match self.phase {
            Phase::Unknown => false,
            Phase::Running => true,
            Phase::Resting { asked } => now.saturating_duration_since(asked) < self.rest_linger,
            Phase::Stopped {
                since,
                after_running,
            } => after_running && now.saturating_duration_since(since) < self.linger,
        }
    }

    /// When [`renderer_wanted`](Self::renderer_wanted) next turns false with nothing observed
    /// meanwhile: the end of the linger after Android stopped while it ran, or began to rest. `None` when only
    /// something observed (a start, a stop, a probe) can change it, so a thread that follows it
    /// sleeps until then.
    pub fn wanted_changes_at(&self, now: Instant) -> Option<Instant> {
        if self.probing {
            return None;
        }
        match self.phase {
            Phase::Stopped {
                since,
                after_running: true,
            } => {
                let end = since + self.linger;
                (now < end).then_some(end)
            }
            Phase::Resting { asked } => {
                let end = asked + self.rest_linger;
                (now < end).then_some(end)
            }
            _ => None,
        }
    }

    /// Whether Android is stopped for good at `now`: stopped, and past the linger.
    pub fn settled_stopped(&self, now: Instant) -> bool {
        matches!(self.phase, Phase::Stopped { .. }) && !self.renderer_wanted(now)
    }

    /// True once for each time Android settles stopped: the moment to release what was held
    /// for it and to trim the process.
    pub fn release_due(&mut self, now: Instant) -> bool {
        if self.released || !self.settled_stopped(now) {
            return false;
        }
        self.released = true;
        true
    }

    /// When [`release_due`](Self::release_due) next says true, while Android is stopped and
    /// that stop has not been released yet: the end of the linger. `None` while it runs, while
    /// nothing is known, and once the stop was released, so a thread that waits for it sleeps
    /// until the state changes.
    pub fn release_at(&self) -> Option<Instant> {
        if self.released || self.probing {
            return None;
        }
        match self.phase {
            Phase::Stopped {
                since,
                after_running,
            } => Some(if after_running {
                since + self.linger
            } else {
                since
            }),
            _ => None,
        }
    }
}

/// A [`Presence`] shared between threads: one feeds it, others wait on it.
#[derive(Debug, Default)]
pub struct SharedPresence {
    presence: Mutex<Presence>,
    changed: Condvar,
    /// Rung when Android starts or stops running, or a probe begins or ends.
    bells: crate::queue::Bells,
}

impl SharedPresence {
    pub fn new() -> Arc<SharedPresence> {
        Arc::new(SharedPresence::default())
    }

    /// The same with another linger, for tests.
    pub fn with_linger(linger: Duration) -> Arc<SharedPresence> {
        Arc::new(SharedPresence {
            presence: Mutex::new(Presence::with_linger(linger)),
            changed: Condvar::new(),
            bells: crate::queue::Bells::default(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Presence> {
        self.presence.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Rings `bell` each time Android starts or stops running here, and when a probe begins or
    /// ends: a thread that waits for the stop to settle ([`SharedPresence::release_at`]) wakes
    /// then, and sleeps otherwise.
    pub fn ring_on_change(&self, bell: &crate::queue::Bell) {
        self.bells.add(bell.clone());
    }

    /// [`Presence::observe`], now.
    pub fn observe(&self, state: Option<SessionState>) {
        let mut presence = self.lock();
        let before = (presence.renderer_wanted(Instant::now()), presence.phase);
        presence.observe(state, Instant::now());
        let wanted = presence.renderer_wanted(Instant::now());
        let phase = presence.phase;
        drop(presence);
        if wanted != before.0 {
            self.changed.notify_all();
        }
        if phase != before.1 {
            self.bells.ring();
        }
    }

    /// [`Presence::probe`].
    pub fn probe(&self) {
        self.lock().probe();
        self.changed.notify_all();
        self.bells.ring();
    }

    /// [`Presence::probe_done`].
    pub fn probe_done(&self) {
        self.lock().probe_done();
        self.changed.notify_all();
        self.bells.ring();
    }

    /// [`Presence::rest_without_renderer`], from now on.
    pub fn rest_without_renderer(&self, may: bool) {
        self.lock().rest_without_renderer(may, Instant::now());
        self.changed.notify_all();
        self.bells.ring();
    }

    /// [`Presence::guest_asked`], now.
    pub fn guest_asked(&self) {
        let mut presence = self.lock();
        let before = presence.renderer_wanted(Instant::now());
        presence.guest_asked(Instant::now());
        let wanted = presence.renderer_wanted(Instant::now());
        drop(presence);
        // While the renderer runs there is nobody to wake: whoever waits for the end of the
        // linger looks again when it was due.
        if wanted != before {
            self.changed.notify_all();
            self.bells.ring();
        }
    }

    /// Takes an event of the tasks' watch. An app the user opens draws within the second, and a
    /// renderer takes most of that to start: it starts while the app does, not once the app
    /// asks for graphics.
    pub fn task_event(&self, event: &TaskEvent) {
        if matches!(event, TaskEvent::Launched { .. }) {
            self.guest_asked();
        }
    }

    /// [`Presence::release_at`].
    pub fn release_at(&self) -> Option<Instant> {
        self.lock().release_at()
    }

    /// [`Presence::renderer_wanted`], now.
    pub fn renderer_wanted(&self) -> bool {
        self.lock().renderer_wanted(Instant::now())
    }

    /// [`Presence::wanted_changes_at`], now.
    pub fn wanted_changes_at(&self) -> Option<Instant> {
        self.lock().wanted_changes_at(Instant::now())
    }

    /// [`Presence::settled_stopped`], now.
    pub fn settled_stopped(&self) -> bool {
        self.lock().settled_stopped(Instant::now())
    }

    /// [`Presence::release_due`], now.
    pub fn release_due(&self) -> bool {
        self.lock().release_due(Instant::now())
    }

    /// Waits up to `timeout` for the renderer to be wanted; true when it is.
    pub fn wait_wanted(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut presence = self.lock();
        loop {
            if presence.renderer_wanted(Instant::now()) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            presence = self
                .changed
                .wait_timeout(presence, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// Feeds `presence` with the session state the service reports, on a thread of its own until
/// `stop` comes: the state when the watch of the status begins, and each change the service
/// sends ([`crate::follower::follow_status`]). The thread sleeps while the state stays.
/// `connect` opens a connection to the service; while it cannot, or after the watch ended,
/// it tries again once `starts` says the service has begun listening, and the state stays as
/// it was.
///
/// `read_settings` is called when each watch begins and each time the service says settings
/// were saved, so a window manager that follows settings of the service reads them then, on
/// the same connection's news, and never on a timer.
pub fn follow_in_background(
    connect: impl FnMut() -> Result<HostApiClient, String> + Send + 'static,
    mut starts: Box<dyn crate::follower::ServiceStarts>,
    presence: Arc<SharedPresence>,
    stop: Stop,
    mut read_settings: impl FnMut() + Send + 'static,
) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("dsa-android-presence".into())
        .spawn(move || {
            // Whether the next status is the first of a watch.
            let fresh = std::cell::Cell::new(true);
            crate::follower::follow_status(
                &stop,
                &mut *starts,
                connect,
                |news| match news {
                    StatusNews::Status(now) => {
                        presence.observe(Some(now.state));
                        if fresh.replace(false) {
                            read_settings();
                        }
                    }
                    StatusNews::SettingsChanged => read_settings(),
                    StatusNews::AndroidVersionsChanged => {}
                },
                |_| {
                    fresh.set(true);
                    presence.observe(None);
                },
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINGER: Duration = Duration::from_secs(10);

    fn at(start: Instant, secs: u64) -> Instant {
        start + Duration::from_secs(secs)
    }

    #[test]
    fn nfr3_the_release_is_due_at_a_known_moment_and_a_change_rings() {
        let start = Instant::now();
        let mut presence = Presence::with_linger(LINGER);
        assert_eq!(presence.release_at(), None, "nothing known yet");
        presence.observe(Some(SessionState::Active), start);
        assert_eq!(presence.release_at(), None, "running");
        presence.observe(Some(SessionState::Stopped), at(start, 2));
        assert_eq!(
            presence.release_at(),
            Some(at(start, 12)),
            "the end of the linger"
        );
        assert!(!presence.release_due(at(start, 11)));
        assert!(presence.release_due(at(start, 12)));
        assert_eq!(presence.release_at(), None, "released: nothing to wait for");

        let shared = SharedPresence::with_linger(LINGER);
        let bell = crate::queue::Bell::new();
        shared.ring_on_change(&bell);
        let mut seen = 0;
        shared.observe(Some(SessionState::Active));
        assert!(bell.wait_until(&mut seen, Some(Instant::now())));
        assert_eq!(seen, 1, "a start rings");
        shared.observe(Some(SessionState::Dozing));
        shared.observe(None);
        shared.observe(Some(SessionState::Stopped));
        assert!(bell.wait_until(&mut seen, Some(Instant::now())));
        assert_eq!(seen, 2, "only the stop rings again");
    }

    #[test]
    fn nfr1_the_renderer_ends_once_android_rests_and_nothing_asks_for_it() {
        let start = Instant::now();
        let rest = REST_LINGER.as_secs();
        let mut presence = Presence::new();
        presence.rest_without_renderer(true, start);
        presence.observe(Some(SessionState::Active), start);
        assert_eq!(presence.wanted_changes_at(start), None, "a window is open");
        assert!(presence.renderer_wanted(at(start, 10 * rest)));

        presence.observe(Some(SessionState::Dozing), at(start, 1));
        assert_eq!(
            presence.wanted_changes_at(at(start, 1)),
            Some(at(start, 1 + rest))
        );
        // The same state said again does not begin the rest anew, and neither does freezing.
        presence.observe(Some(SessionState::Dozing), at(start, 5));
        presence.observe(Some(SessionState::Frozen), at(start, 6));
        presence.observe(None, at(start, 7));
        assert!(presence.renderer_wanted(at(start, rest)));
        assert!(!presence.renderer_wanted(at(start, 1 + rest)));
        assert_eq!(presence.wanted_changes_at(at(start, 1 + rest)), None);
        // Android still runs: nothing held for it is released.
        assert!(!presence.settled_stopped(at(start, 9 * rest)));
        assert!(!presence.release_due(at(start, 9 * rest)));

        presence.observe(Some(SessionState::Active), at(start, 9 * rest));
        assert!(presence.renderer_wanted(at(start, 9 * rest)));
    }

    #[test]
    fn nfr1_a_resting_guest_that_asks_for_graphics_gets_a_renderer() {
        let start = Instant::now();
        let rest = REST_LINGER.as_secs();
        let mut presence = Presence::new();
        presence.rest_without_renderer(true, start);
        presence.observe(Some(SessionState::Dozing), start);
        presence.guest_asked(at(start, 10));
        assert!(
            presence.renderer_wanted(at(start, 9 + rest)),
            "used meanwhile"
        );
        assert!(!presence.renderer_wanted(at(start, 10 + rest)));

        presence.guest_asked(at(start, 5 * rest));
        assert!(presence.renderer_wanted(at(start, 5 * rest)));
        assert!(!presence.renderer_wanted(at(start, 6 * rest)));

        // A stopped Android has no programs: what it asked for last is nothing to run for.
        presence.observe(Some(SessionState::Stopped), at(start, 7 * rest));
        presence.guest_asked(at(start, 8 * rest));
        assert!(!presence.renderer_wanted(at(start, 8 * rest)));
    }

    #[test]
    fn nfr1_the_renderer_stays_through_a_rest_where_connections_cannot_wait() {
        let start = Instant::now();
        let mut presence = Presence::new();
        presence.observe(Some(SessionState::Dozing), start);
        assert!(presence.renderer_wanted(at(start, 100_000)));
        assert_eq!(presence.wanted_changes_at(start), None);
        // Once they can, a rest under way counts from then.
        presence.rest_without_renderer(true, at(start, 500));
        let end = at(start, 500) + REST_LINGER;
        assert_eq!(presence.wanted_changes_at(at(start, 500)), Some(end));
        presence.rest_without_renderer(false, at(start, 501));
        assert!(presence.renderer_wanted(end));
    }

    #[test]
    fn nfr1_the_supervisor_hears_the_guest_ask_only_when_no_renderer_runs() {
        let shared = SharedPresence::new();
        shared.rest_without_renderer(true);
        shared.observe(Some(SessionState::Dozing));
        let bell = crate::queue::Bell::new();
        shared.ring_on_change(&bell);
        let mut seen = 0;
        shared.guest_asked();
        bell.wait_until(&mut seen, Some(Instant::now()));
        assert_eq!(seen, 0, "a renderer runs");

        let long_ago = Instant::now().checked_sub(REST_LINGER * 2).unwrap();
        shared.lock().guest_asked(long_ago);
        assert!(!shared.renderer_wanted());
        shared.guest_asked();
        bell.wait_until(&mut seen, Some(Instant::now()));
        assert_eq!(seen, 1);
        assert!(shared.renderer_wanted());
    }

    #[test]
    fn nfr4_opening_an_app_starts_the_renderer_before_the_app_asks_for_it() {
        let shared = SharedPresence::new();
        shared.rest_without_renderer(true);
        shared.observe(Some(SessionState::Dozing));
        let long_ago = Instant::now().checked_sub(REST_LINGER * 2).unwrap();
        shared.lock().guest_asked(long_ago);
        shared.task_event(&TaskEvent::Removed { task_id: 7 });
        assert!(!shared.renderer_wanted());
        shared.task_event(&TaskEvent::Launched {
            package_name: "com.example".into(),
        });
        assert!(shared.renderer_wanted());
    }

    #[test]
    fn nfr1_no_renderer_runs_while_android_is_stopped_from_the_start() {
        let start = Instant::now();
        let mut presence = Presence::with_linger(LINGER);
        assert!(!presence.renderer_wanted(start), "nothing known yet");
        presence.observe(Some(SessionState::Stopped), start);
        assert!(!presence.renderer_wanted(start));
        assert!(!presence.renderer_wanted(at(start, 60)));
        // What was held is released at once: Android never ran here.
        assert!(presence.release_due(start));
        assert!(!presence.release_due(at(start, 1)), "once per stop");
    }

    #[test]
    fn nfr1_the_renderer_starts_as_android_starts_before_its_first_frame() {
        let start = Instant::now();
        let mut presence = Presence::with_linger(LINGER);
        presence.observe(Some(SessionState::Stopped), start);
        presence.observe(Some(SessionState::Starting), at(start, 1));
        assert!(presence.renderer_wanted(at(start, 1)));
        for running in [
            SessionState::Active,
            SessionState::Dozing,
            SessionState::Frozen,
            SessionState::Stalled,
            SessionState::Stopping,
        ] {
            presence.observe(Some(running), at(start, 2));
            assert!(presence.renderer_wanted(at(start, 2)), "{running:?}");
            assert!(!presence.release_due(at(start, 2)), "{running:?}");
        }
    }

    #[test]
    fn nfr1_the_renderer_ends_once_android_has_stopped_for_the_linger() {
        let start = Instant::now();
        let mut presence = Presence::with_linger(LINGER);
        presence.observe(Some(SessionState::Active), start);
        presence.observe(Some(SessionState::Stopped), at(start, 5));
        assert!(presence.renderer_wanted(at(start, 14)), "still lingering");
        assert!(!presence.release_due(at(start, 14)));
        assert!(!presence.renderer_wanted(at(start, 15)));
        assert!(presence.release_due(at(start, 15)));
        assert!(!presence.release_due(at(start, 16)));
        // Stopped reported again does not move the moment it stopped.
        presence.observe(Some(SessionState::Stopped), at(start, 20));
        assert!(!presence.renderer_wanted(at(start, 20)));
    }

    #[test]
    fn nfr1_a_restart_of_android_keeps_the_renderer() {
        let start = Instant::now();
        let mut presence = Presence::with_linger(LINGER);
        presence.observe(Some(SessionState::Active), start);
        presence.observe(Some(SessionState::Stopped), at(start, 1));
        presence.observe(Some(SessionState::Starting), at(start, 3));
        for secs in 1..30 {
            assert!(presence.renderer_wanted(at(start, secs)), "{secs} s");
        }
        assert!(!presence.release_due(at(start, 30)));
    }

    #[test]
    fn nfr1_a_state_that_cannot_be_read_changes_nothing() {
        let start = Instant::now();
        let mut presence = Presence::with_linger(LINGER);
        presence.observe(None, start);
        assert!(!presence.renderer_wanted(start));
        presence.observe(Some(SessionState::Active), start);
        presence.observe(None, at(start, 60));
        assert!(presence.renderer_wanted(at(start, 60)));
    }

    #[test]
    fn nfr1_each_stop_releases_once() {
        let start = Instant::now();
        let mut presence = Presence::with_linger(LINGER);
        presence.observe(Some(SessionState::Active), start);
        presence.observe(Some(SessionState::Stopped), at(start, 1));
        assert!(presence.release_due(at(start, 20)));
        presence.observe(Some(SessionState::Starting), at(start, 30));
        presence.observe(Some(SessionState::Stopped), at(start, 40));
        assert!(!presence.release_due(at(start, 45)));
        assert!(presence.release_due(at(start, 50)));
    }

    #[test]
    fn nfr1_one_probe_runs_the_first_renderer_while_android_is_stopped() {
        let start = Instant::now();
        let mut presence = Presence::with_linger(LINGER);
        presence.observe(Some(SessionState::Stopped), start);
        presence.probe();
        assert!(presence.renderer_wanted(start));
        assert!(
            !presence.release_due(start),
            "nothing is released while it probes"
        );
        presence.probe_done();
        assert!(!presence.renderer_wanted(start));
        assert!(presence.release_due(start));
    }

    #[test]
    fn nfr1_a_waiting_thread_is_woken_when_android_starts() {
        let shared = SharedPresence::with_linger(LINGER);
        shared.observe(Some(SessionState::Stopped));
        assert!(!shared.wait_wanted(Duration::from_millis(10)));
        let feeder = Arc::clone(&shared);
        let started = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            feeder.observe(Some(SessionState::Starting));
        });
        assert!(shared.wait_wanted(Duration::from_secs(10)));
        started.join().unwrap();
    }
}
