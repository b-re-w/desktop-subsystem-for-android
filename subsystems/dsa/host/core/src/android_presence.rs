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
//!   ([`Presence::connections_wait`]), a start of Android brings none by itself: the guest's
//!   kernel and services come up first, and draw nothing. The first connection does, which the
//!   guest's composer opens while SurfaceFlinger is still to be started.
//! - There it also ends once Android has rested for [`REST_LINGER`]: dozing or frozen with its screen off, and nothing in the guest has asked
//!   for graphics meanwhile ([`Presence::guest_asked`]). It starts again when the user opens an
//!   app ([`SharedPresence::task_event`]), with the first such connection, or as Android leaves
//!   its rest, whichever comes first. The first rest after a start in which no app was opened
//!   has no last window to linger after: the renderer, which only the start itself used, ends
//!   as that rest begins.
//! - A rest does not mean no window: one that is minimized lets the screen go off too, and the
//!   app behind it goes on with what it had. Pictures an app keeps as hardware bitmaps exist
//!   only in the renderer, and an app that finds its device gone draws them empty. So the
//!   renderer stays, past the linger, while an app holds a color buffer in it, or holds a
//!   device and has a task ([`Presence::holds`]); the last one to let go ends it.
//! - Holders that no window will show soon are cleared away: once the linger has passed, the
//!   guest is told which processes without a task the renderer still waits for
//!   ([`SharedPresence::tell_kept`]), and ends those it keeps only as a cache. One it must not
//!   end keeps the renderer for as long as it has a color buffer, never for a device alone.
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

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dsa_protocol::renderer::types::GraphicsHolder;
use dsa_transport::Stop;

use crate::host_api::{HostApiClient, StatusNews};
use crate::install_policy::AGENT_PACKAGE;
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
    /// Android starts, where the guest's first graphics connection can wait for the renderer,
    /// and none has come yet.
    Starting,
    /// Android runs and rests, where the renderer may end meanwhile. `asked` is when the rest
    /// began or the guest last asked for graphics; `None` in the rest that follows a start in
    /// which no app was opened, until the guest asks.
    Resting { asked: Option<Instant> },
    /// Android is stopped, since `since`. `after_running` when a renderer was wanted for it
    /// until then, so the renderer lingers. `asked` when a graphics connection came since: the
    /// next start's, whose state is reported later than it.
    Stopped {
        since: Instant,
        after_running: bool,
        asked: bool,
    },
}

/// Whether Android runs, and what follows from it for the host's processes.
#[derive(Debug, Clone)]
pub struct Presence {
    phase: Phase,
    released: bool,
    probing: bool,
    linger: Duration,
    /// Whether an app was opened since Android started, as far as is known: true until a start
    /// has been seen.
    app_opened: bool,
    /// Whether the guest's graphics connections wait for a renderer that is not there.
    waits: bool,
    rest_linger: Duration,
    /// The last state read.
    state: Option<SessionState>,
    /// The guest's processes that have something in the renderer, as it last said.
    holders: Vec<GraphicsHolder>,
    /// The guest's open tasks: each one's package and the user ID its app runs as.
    tasks: BTreeMap<i32, (String, u32)>,
}

/// What keeps the renderer past the linger while Android rests, and what the guest is asked to
/// clear away for it. Both are empty while the renderer runs for another reason, or not at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    /// The apps' processes that keep it.
    pub by: Vec<GraphicsHolder>,
    /// The guest's process IDs it waits for that no task has a window of.
    pub waits: Vec<u32>,
}

impl Kept {
    /// The line for the log.
    pub fn describe(&self) -> String {
        if self.by.is_empty() {
            return "no app keeps the graphics renderer past the rest of Android".into();
        }
        let by: Vec<String> = self
            .by
            .iter()
            .map(|holder| {
                let what = match (holder.color_buffers, holder.device) {
                    (true, true) => "color buffers and a device",
                    (true, false) => "color buffers",
                    _ => "a device",
                };
                format!(
                    "{} (pid {}, {what})",
                    holder.process_name, holder.process_id
                )
            })
            .collect();
        format!(
            "Android rests, and the graphics renderer stays for {}; it waits for the processes \
             {:?} without a window",
            by.join(", "),
            self.waits
        )
    }
}

/// The user IDs Android gives apps, within each of its users.
const APP_IDS: std::ops::Range<u32> = 10_000..20_000;
const IDS_PER_USER: u32 = 100_000;

/// Whether `holder` is an app's process, which may go on with what it has in the renderer. The
/// others make theirs anew: the system's own programs, which draw again when the screen comes
/// on, and the agent, whose pictures are in its own memory.
fn is_apps(holder: &GraphicsHolder) -> bool {
    let name = holder.process_name.as_str();
    if name == AGENT_PACKAGE
        || name
            .strip_prefix(AGENT_PACKAGE)
            .is_some_and(|rest| rest.starts_with(':'))
    {
        return false;
    }
    // An app that runs as one of the system's users (the settings, the telephone) is told by
    // its name: Android refuses an app's process name without a dot, a system program is named
    // by its path or a single word, and the media services by "media." and what they do.
    APP_IDS.contains(&(holder.uid % IDS_PER_USER))
        || (name.contains('.') && !name.contains('/') && !name.starts_with("media."))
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
            app_opened: true,
            waits: false,
            rest_linger: REST_LINGER,
            state: None,
            holders: Vec::new(),
            tasks: BTreeMap::new(),
        }
    }

    /// The guest's processes that have something in the renderer are `holders` now; none once
    /// the renderer is gone.
    pub fn hold(&mut self, holders: Vec<GraphicsHolder>) {
        self.holders = holders;
    }

    /// The guest's tasks are those of `events` now: a new watch of them began.
    pub fn sync_tasks(&mut self, events: &[TaskEvent]) {
        self.tasks.clear();
        for event in events {
            self.task_event(event);
        }
    }

    /// Takes an event of the tasks' watch.
    pub fn task_event(&mut self, event: &TaskEvent) {
        match event {
            TaskEvent::Launched { .. } => self.app_opened = true,
            TaskEvent::Updated(task) => {
                self.app_opened = true;
                self.tasks
                    .insert(task.task_id, (task.package_name.clone(), task.uid));
            }
            TaskEvent::Removed { task_id } => {
                self.tasks.remove(task_id);
            }
            _ => {}
        }
    }

    /// Whether an open task is `holder`'s app's. Android names an app's process after its
    /// package, unless the app chose another name; its user ID tells it then.
    fn has_task(&self, holder: &GraphicsHolder) -> bool {
        self.tasks.values().any(|(package, uid)| {
            (*uid != 0 && *uid == holder.uid)
                || holder
                    .process_name
                    .strip_prefix(package.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        })
    }

    /// Whether the renderer may not end under `holder`: it is an app's process, and has a color
    /// buffer, whose content may exist nowhere else, or a device behind an open window.
    pub fn holds(&self, holder: &GraphicsHolder) -> bool {
        is_apps(holder) && (holder.color_buffers || (holder.device && self.has_task(holder)))
    }

    /// What keeps the renderer at `now` although the linger of Android's rest has passed.
    pub fn kept(&self, now: Instant) -> Kept {
        let Phase::Resting { asked } = self.phase else {
            return Kept::default();
        };
        if self.probing || self.lingers(asked, now) {
            return Kept::default();
        }
        let by: Vec<GraphicsHolder> = (self.holders.iter())
            .filter(|holder| self.holds(holder))
            .cloned()
            .collect();
        if by.is_empty() {
            return Kept::default();
        }
        // The agent's own process is waited for too, though it keeps nothing here: with the
        // renderer staying, what it drew with stays for nothing unless it lets go.
        let waits = (self.holders.iter())
            .filter(|holder| {
                if is_apps(holder) {
                    holder.color_buffers && !self.has_task(holder)
                } else {
                    holder.process_name == AGENT_PACKAGE
                }
            })
            .map(|holder| holder.process_id)
            .collect();
        Kept { by, waits }
    }

    /// Takes the session state the service reported at `now`; `None` when it could not be
    /// read, which changes nothing.
    pub fn observe(&mut self, state: Option<SessionState>, now: Instant) {
        let Some(state) = state else {
            return;
        };
        self.state = Some(state);
        let wanted = self.wanted_by_android(now);
        if android_runs(state) {
            let starts = state == SessionState::Starting;
            if starts && matches!(self.phase, Phase::Stopped { .. }) {
                self.app_opened = false;
            }
            let rests = self.waits && matches!(state, SessionState::Dozing | SessionState::Frozen);
            // A start that stalls is still one, and stopping draws nothing by itself.
            let up = !matches!(
                state,
                SessionState::Starting | SessionState::Stalled | SessionState::Stopping
            );
            self.phase = match self.phase {
                // A renderer that still lingers from before a restart stays for it.
                Phase::Stopped { asked: false, .. } if starts && self.waits && !wanted => {
                    Phase::Starting
                }
                Phase::Starting if self.waits && !up => Phase::Starting,
                Phase::Resting { asked } if rests => Phase::Resting { asked },
                Phase::Resting { asked } if self.waits && state == SessionState::Stopping => {
                    Phase::Resting { asked }
                }
                _ if rests => Phase::Resting {
                    asked: self.app_opened.then_some(now),
                },
                _ => Phase::Running,
            };
            self.released = false;
            return;
        }
        if !matches!(self.phase, Phase::Stopped { .. }) {
            self.phase = Phase::Stopped {
                since: now,
                after_running: wanted,
                asked: false,
            };
        }
    }

    /// Whether the guest's graphics connections wait, from `now` on, for a renderer that is not
    /// there, so that Android may start and rest without one. Only a host that keeps them for
    /// the next renderer may say so: elsewhere the guest's programs would find nothing to draw
    /// with.
    pub fn connections_wait(&mut self, wait: bool, now: Instant) {
        if self.waits != wait {
            self.waits = wait;
            self.observe(self.state, now);
        }
    }

    /// The guest asked for graphics at `now`: one of its programs opened a connection. A
    /// renderer that ended for the rest is wanted again, and the rest begins anew. The first
    /// one of a start brings the start's renderer.
    pub fn guest_asked(&mut self, now: Instant) {
        match &mut self.phase {
            Phase::Resting { asked } => *asked = Some(now),
            Phase::Starting => self.phase = Phase::Running,
            Phase::Stopped { asked, .. } => *asked = true,
            Phase::Unknown | Phase::Running => {}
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
        self.probing || self.wanted_by_android(now)
    }

    /// Whether a rest in which the guest last asked at `asked` still lingers at `now`.
    fn lingers(&self, asked: Option<Instant>, now: Instant) -> bool {
        asked.is_some_and(|asked| now.saturating_duration_since(asked) < self.rest_linger)
    }

    /// [`renderer_wanted`](Self::renderer_wanted), a probe aside.
    fn wanted_by_android(&self, now: Instant) -> bool {
        match self.phase {
            Phase::Unknown | Phase::Starting => false,
            Phase::Running => true,
            Phase::Resting { asked } => {
                self.lingers(asked, now) || self.holders.iter().any(|holder| self.holds(holder))
            }
            Phase::Stopped {
                since,
                after_running,
                ..
            } => after_running && now.saturating_duration_since(since) < self.linger,
        }
    }

    /// When [`renderer_wanted`](Self::renderer_wanted) next turns false with nothing observed
    /// meanwhile: the end of the linger after Android stopped while it ran, or began to rest.
    /// `None` when only something observed (a start, a stop, a probe, a holder) can change it,
    /// so a thread that follows it sleeps until then.
    pub fn wanted_changes_at(&self, now: Instant) -> Option<Instant> {
        if self.probing {
            return None;
        }
        match self.phase {
            Phase::Stopped {
                since,
                after_running: true,
                ..
            } => {
                let end = since + self.linger;
                (now < end).then_some(end)
            }
            Phase::Resting { asked: Some(asked) } => {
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
                ..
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
    /// Rung when Android starts or stops running, a probe begins or ends, or what the guest
    /// has in the renderer changes whether it is wanted.
    bells: crate::queue::Bells,
    /// Who hears what keeps the renderer. Its lock is taken before the presence's, and held
    /// while it is told, so the words go out in the order of what they say.
    kept: Mutex<KeptNews>,
}

/// Who [`SharedPresence::tell_kept`] tells.
type TellKept = Box<dyn Fn(&Kept) + Send>;

/// What [`SharedPresence::tell_kept`] was given, and what it was last told.
#[derive(Default)]
struct KeptNews {
    tell: Option<TellKept>,
    /// `None` when whoever hears it may know nothing, or something old.
    told: Option<Kept>,
}

impl std::fmt::Debug for KeptNews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KeptNews({:?})", self.told)
    }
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
            kept: Mutex::default(),
        })
    }

    /// The same with another linger of a rest, for tests.
    pub fn with_rest_linger(linger: Duration) -> Arc<SharedPresence> {
        let shared = SharedPresence::default();
        shared.lock().rest_linger = linger;
        Arc::new(shared)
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
        self.settle();
    }

    /// Changes what is known, and wakes whoever waits when that changes whether the renderer
    /// is wanted, or gives that an end it did not have: whoever sleeps with no end to wait for
    /// would miss it. A linger that only lasts longer wakes nobody, who looks again at the end
    /// it knew.
    fn change(&self, change: impl FnOnce(&mut Presence)) {
        let mut presence = self.lock();
        let now = Instant::now();
        let wanted = presence.renderer_wanted(now);
        let ends = presence.wanted_changes_at(now).is_some();
        change(&mut presence);
        let wakes = presence.renderer_wanted(now) != wanted
            || (!ends && presence.wanted_changes_at(now).is_some());
        drop(presence);
        if wakes {
            self.changed.notify_all();
            self.bells.ring();
        }
        self.settle();
    }

    /// [`Presence::hold`]: the renderer said what the guest's processes have in it.
    pub fn hold(&self, holders: Vec<GraphicsHolder>) {
        self.change(|presence| presence.hold(holders));
    }

    /// Has `tell` told what keeps the renderer past the linger while Android rests, each time
    /// that changes, on the thread that changed it: `tell` must not wait. The window manager
    /// passes the processes waited for on to the guest.
    pub fn tell_kept(&self, tell: impl Fn(&Kept) + Send + 'static) {
        self.kept_news().tell = Some(Box::new(tell));
        self.settle();
    }

    fn kept_news(&self) -> std::sync::MutexGuard<'_, KeptNews> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tells what keeps the renderer now, when that is news. Everything that changes it comes
    /// here by itself; the end of the linger changes it with nothing happening, and the thread
    /// that follows [`wanted_changes_at`](Self::wanted_changes_at) calls this then.
    pub fn settle(&self) {
        let mut news = self.kept_news();
        let now = self.lock().kept(Instant::now());
        if news.told.as_ref() == Some(&now) {
            return;
        }
        if let Some(tell) = &news.tell {
            tell(&now);
            news.told = Some(now);
        }
    }

    /// [`Presence::probe`].
    pub fn probe(&self) {
        self.lock().probe();
        self.changed.notify_all();
        self.bells.ring();
        self.settle();
    }

    /// [`Presence::probe_done`].
    pub fn probe_done(&self) {
        self.lock().probe_done();
        self.changed.notify_all();
        self.bells.ring();
        self.settle();
    }

    /// [`Presence::connections_wait`], from now on.
    pub fn connections_wait(&self, may: bool) {
        self.lock().connections_wait(may, Instant::now());
        self.changed.notify_all();
        self.bells.ring();
        self.settle();
    }

    /// [`Presence::guest_asked`], now.
    pub fn guest_asked(&self) {
        self.change(|presence| presence.guest_asked(Instant::now()));
    }

    /// Takes an event of the tasks' watch. An app the user opens draws within the second, and a
    /// renderer takes most of that to start: it starts while the app does, not once the app
    /// asks for graphics.
    pub fn task_event(&self, event: &TaskEvent) {
        match event {
            TaskEvent::Launched { .. } => self.change(|presence| {
                presence.task_event(event);
                presence.guest_asked(Instant::now());
            }),
            TaskEvent::Updated(_) | TaskEvent::Removed { .. } => {
                self.change(|presence| presence.task_event(event))
            }
            _ => {}
        }
    }

    /// A new watch of the tasks began, with `events` as the tasks there are. The service may
    /// have started again and know nothing of what the renderer waits for, so that is told
    /// again.
    pub fn sync_tasks(&self, events: &[TaskEvent]) {
        self.kept_news().told = None;
        self.change(|presence| presence.sync_tasks(events));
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
                    StatusNews::VersionsChanged => {}
                },
                |_| {
                    fresh.set(true);
                    presence.observe(None);
                },
            )
        })
}

/// Says when Android begins to rest: once for each rest, however often its state is seen.
///
/// What a program filled while Android was used (its start, its windows) is then given back, and stays
/// away until something happens again.
#[derive(Debug, Default)]
pub struct RestBegins {
    rests: bool,
}

impl RestBegins {
    /// Whether `state` is the first of a rest.
    pub fn seen(&mut self, state: SessionState) -> bool {
        let rests = matches!(state, SessionState::Dozing | SessionState::Frozen);
        !std::mem::replace(&mut self.rests, rests) && rests
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr1_a_rest_begins_once_until_android_is_used_again() {
        use SessionState::{Active, Dozing, Frozen, Starting, Stopped};
        let mut begins = RestBegins::default();
        let states = [
            Starting, Active, Dozing, Dozing, Frozen, Active, Dozing, Stopped, Stopped,
        ];
        let said: Vec<bool> = states.map(|state| begins.seen(state)).into();
        assert_eq!(
            said,
            [false, false, true, false, false, false, true, false, false]
        );
    }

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
        presence.connections_wait(true, start);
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
        presence.connections_wait(true, start);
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
        presence.connections_wait(true, at(start, 500));
        let end = at(start, 500) + REST_LINGER;
        assert_eq!(presence.wanted_changes_at(at(start, 500)), Some(end));
        presence.connections_wait(false, at(start, 501));
        assert!(presence.renderer_wanted(end));
    }

    #[test]
    fn nfr1_the_supervisor_hears_the_guest_ask_only_when_no_renderer_runs() {
        let shared = SharedPresence::new();
        shared.connections_wait(true);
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

    /// An Android that starts at `start` from a stop, on a host where its connections wait.
    fn starting(start: Instant) -> Presence {
        let mut presence = Presence::new();
        presence.connections_wait(true, start);
        presence.observe(Some(SessionState::Stopped), start);
        presence.observe(Some(SessionState::Starting), start);
        presence
    }

    #[test]
    fn nfr1_a_start_has_no_renderer_until_the_guest_first_asks_for_graphics() {
        let start = Instant::now();
        let mut presence = starting(start);
        assert!(!presence.renderer_wanted(start));
        assert_eq!(presence.wanted_changes_at(start), None);
        // Nothing but the guest changes that, however long the start takes.
        presence.observe(Some(SessionState::Starting), at(start, 20));
        presence.observe(Some(SessionState::Stalled), at(start, 400));
        presence.observe(None, at(start, 401));
        assert!(!presence.renderer_wanted(at(start, 500)));
        // Its composer connects: the renderer is there for the rest of the start.
        presence.guest_asked(at(start, 501));
        assert!(presence.renderer_wanted(at(start, 501)));
        presence.observe(Some(SessionState::Starting), at(start, 502));
        assert!(presence.renderer_wanted(at(start, 10_000)));
        presence.observe(Some(SessionState::Active), at(start, 10_001));
        assert!(presence.renderer_wanted(at(start, 20_000)));
    }

    #[test]
    fn nfr1_a_connection_that_comes_before_the_start_is_reported_is_not_lost() {
        let start = Instant::now();
        let mut presence = Presence::new();
        presence.connections_wait(true, start);
        presence.observe(Some(SessionState::Stopped), start);
        presence.guest_asked(at(start, 1));
        assert!(!presence.renderer_wanted(at(start, 1)));
        presence.observe(Some(SessionState::Starting), at(start, 2));
        assert!(presence.renderer_wanted(at(start, 2)));
    }

    #[test]
    fn nfr1_a_probe_during_a_start_ends_with_its_answer() {
        let start = Instant::now();
        let mut presence = Presence::new();
        presence.connections_wait(true, start);
        presence.observe(Some(SessionState::Stopped), start);
        presence.probe();
        presence.observe(Some(SessionState::Starting), at(start, 1));
        assert!(presence.renderer_wanted(at(start, 1)));
        presence.probe_done();
        assert!(!presence.renderer_wanted(at(start, 2)));
        presence.guest_asked(at(start, 3));
        assert!(presence.renderer_wanted(at(start, 3)));
    }

    #[test]
    fn nfr1_a_start_whose_guest_cannot_wait_has_its_renderer_at_once() {
        let start = Instant::now();
        // Found out during the start: the guest takes its connections elsewhere.
        let mut presence = starting(start);
        presence.connections_wait(false, at(start, 1));
        assert!(presence.renderer_wanted(at(start, 1)));
        // A window manager that comes up in the middle of a start does not know what of the
        // guest is connected already.
        let mut presence = Presence::new();
        presence.connections_wait(true, start);
        presence.observe(Some(SessionState::Starting), start);
        assert!(presence.renderer_wanted(start));
    }

    #[test]
    fn nfr1_the_renderer_of_a_start_without_an_app_ends_as_android_begins_to_rest() {
        let start = Instant::now();
        let mut presence = starting(start);
        presence.guest_asked(at(start, 15));
        presence.observe(Some(SessionState::Active), at(start, 40));
        assert!(presence.renderer_wanted(at(start, 69)), "the screen is on");
        presence.observe(Some(SessionState::Dozing), at(start, 70));
        assert!(!presence.renderer_wanted(at(start, 70)));
        assert_eq!(presence.wanted_changes_at(at(start, 70)), None);
        // Whatever asks after that has one, for as long as in any rest.
        presence.guest_asked(at(start, 100));
        assert!(presence.renderer_wanted(at(start, 100)));
        let end = at(start, 100) + REST_LINGER;
        assert_eq!(presence.wanted_changes_at(at(start, 100)), Some(end));
        assert!(!presence.renderer_wanted(end));
    }

    #[test]
    fn nfr4_a_rest_after_an_app_still_lingers_for_the_next_one() {
        let start = Instant::now();
        for event in [
            TaskEvent::Launched {
                package_name: "com.example.app".into(),
            },
            opened(7, "com.example.app", 10_101),
        ] {
            let mut presence = starting(start);
            presence.guest_asked(at(start, 15));
            presence.observe(Some(SessionState::Active), at(start, 40));
            presence.task_event(&event);
            presence.task_event(&TaskEvent::Removed { task_id: 7 });
            presence.observe(Some(SessionState::Dozing), at(start, 100));
            let end = at(start, 100) + REST_LINGER;
            assert_eq!(presence.wanted_changes_at(at(start, 100)), Some(end));
            assert!(presence.renderer_wanted(at(start, 101)));

            // The next start begins with no app again.
            presence.observe(Some(SessionState::Stopped), at(start, 1000));
            presence.observe(Some(SessionState::Starting), at(start, 2000));
            presence.guest_asked(at(start, 2015));
            presence.observe(Some(SessionState::Dozing), at(start, 2070));
            assert!(!presence.renderer_wanted(at(start, 2070)));
        }
    }

    #[test]
    fn nfr1_stopping_an_android_that_has_no_renderer_starts_none() {
        let start = Instant::now();
        let late = 2 * REST_LINGER.as_secs();
        let mut rested = resting(start);
        assert!(!rested.renderer_wanted(at(start, late)));
        let mut begun = starting(start);
        for presence in [&mut rested, &mut begun] {
            presence.observe(Some(SessionState::Stopping), at(start, late));
            assert!(!presence.renderer_wanted(at(start, late)));
            presence.observe(Some(SessionState::Stopped), at(start, late + 1));
            assert!(!presence.renderer_wanted(at(start, late + 1)));
            assert!(presence.release_due(at(start, late + 1)));
        }
        // One whose programs draw while it stops has its renderer.
        let mut presence = resting(start);
        presence.observe(Some(SessionState::Stopping), at(start, late));
        presence.guest_asked(at(start, late + 1));
        assert!(presence.renderer_wanted(at(start, late + 1)));
    }

    #[test]
    fn nfr1_the_first_connection_of_a_start_wakes_the_supervisor() {
        let shared = SharedPresence::new();
        shared.connections_wait(true);
        shared.observe(Some(SessionState::Stopped));
        shared.observe(Some(SessionState::Starting));
        let bell = crate::queue::Bell::new();
        shared.ring_on_change(&bell);
        let mut seen = 0;
        shared.guest_asked();
        bell.wait_until(&mut seen, Some(Instant::now()));
        assert_eq!(seen, 1);
        assert!(shared.renderer_wanted());
        shared.guest_asked();
        bell.wait_until(&mut seen, Some(Instant::now()));
        assert_eq!(seen, 1, "it runs already");
    }

    #[test]
    fn nfr4_opening_an_app_starts_the_renderer_before_the_app_asks_for_it() {
        let shared = SharedPresence::new();
        shared.connections_wait(true);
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

    fn holder(pid: u32, name: &str, uid: u32, device: bool, color_buffers: bool) -> GraphicsHolder {
        GraphicsHolder {
            process_id: pid,
            process_name: name.into(),
            uid,
            device,
            color_buffers,
        }
    }

    fn opened(task_id: i32, package: &str, uid: u32) -> TaskEvent {
        TaskEvent::Updated(crate::tasks::Task {
            task_id,
            package_name: package.into(),
            uid,
            ..Default::default()
        })
    }

    /// An Android that rests from `start` on, with its renderer free to end.
    fn resting(start: Instant) -> Presence {
        let mut presence = Presence::new();
        presence.connections_wait(true, start);
        presence.observe(Some(SessionState::Dozing), start);
        presence
    }

    #[test]
    fn nfr5_a_minimized_app_that_has_something_in_the_renderer_keeps_it() {
        let start = Instant::now();
        let late = at(start, 100 * REST_LINGER.as_secs());
        let mut presence = resting(start);
        presence.task_event(&opened(7, "com.example.app", 10_101));
        assert!(!presence.renderer_wanted(late), "it holds nothing");
        for (device, color_buffers) in [(true, true), (true, false), (false, true)] {
            presence.hold(vec![holder(
                40,
                "com.example.app",
                10_101,
                device,
                color_buffers,
            )]);
            assert!(presence.renderer_wanted(late), "{device} {color_buffers}");
            let kept = presence.kept(late);
            assert_eq!(kept.by.len(), 1);
            assert_eq!(kept.waits, [0u32; 0], "its window opens again: not to end");
        }
        // Nothing wakes the supervisor on a timer meanwhile.
        assert_eq!(presence.wanted_changes_at(late), None);
        // Before the linger ends there is nothing to say.
        assert_eq!(presence.kept(at(start, 1)), Kept::default());

        // It let go of everything (Android trimmed it), or its process ended.
        presence.hold(vec![]);
        assert!(!presence.renderer_wanted(late));
        assert_eq!(presence.kept(late), Kept::default());
    }

    #[test]
    fn nfr1_closing_the_task_leaves_a_device_nothing_to_keep_the_renderer_for() {
        let start = Instant::now();
        let late = at(start, 100 * REST_LINGER.as_secs());
        let mut presence = resting(start);
        presence.task_event(&opened(7, "com.example.app", 10_101));
        presence.hold(vec![holder(40, "com.example.app", 10_101, true, false)]);
        assert!(presence.renderer_wanted(late));
        presence.task_event(&TaskEvent::Removed { task_id: 7 });
        assert!(!presence.renderer_wanted(late));

        // A new watch says the same with the tasks it begins with.
        presence.sync_tasks(&[opened(8, "com.example.app", 10_101)]);
        assert!(presence.renderer_wanted(late));
        presence.sync_tasks(&[]);
        assert!(!presence.renderer_wanted(late));
    }

    #[test]
    fn nfr1_a_service_without_a_window_does_not_keep_the_renderer_with_a_device() {
        let start = Instant::now();
        let late = at(start, 100 * REST_LINGER.as_secs());
        let mut presence = resting(start);
        // An app that plays with its window closed, and Google's services.
        presence.hold(vec![
            holder(40, "com.example.player", 10_102, true, false),
            holder(41, "com.google.android.gms", 10_103, true, false),
        ]);
        presence.task_event(&opened(7, "com.example.app", 10_101));
        assert!(!presence.renderer_wanted(late));
        assert_eq!(presence.kept(late), Kept::default());
        // Its pictures do, and it is said to be waited for: whether it may be ended is
        // Android's to know.
        presence.hold(vec![holder(40, "com.example.player", 10_102, true, true)]);
        assert!(presence.renderer_wanted(late));
        assert_eq!(presence.kept(late).waits, [40]);
    }

    #[test]
    fn nfr5_a_process_not_named_after_its_package_is_its_apps_by_its_user() {
        let start = Instant::now();
        let late = at(start, 100 * REST_LINGER.as_secs());
        let mut presence = resting(start);
        presence.task_event(&opened(7, "com.example.app", 10_101));
        presence.hold(vec![holder(40, "org.custom.screen", 10_101, true, false)]);
        assert!(presence.renderer_wanted(late), "by its user");
        presence.hold(vec![holder(40, "com.example.app:screen", 0, true, false)]);
        assert!(presence.renderer_wanted(late), "by its name");
        // Another app whose package begins the same, and one whose user is not known.
        presence.hold(vec![
            holder(41, "com.example.application", 10_104, true, false),
            holder(42, "org.custom.screen", 0, true, false),
        ]);
        assert!(!presence.renderer_wanted(late));
        // Two unknown users are not the same one.
        presence.sync_tasks(&[opened(7, "com.example.app", 0)]);
        assert!(!presence.renderer_wanted(late));
        // An app may be named anything: its user says it is one.
        presence.hold(vec![holder(43, "", 10_101, false, true)]);
        assert!(presence.renderer_wanted(late));
    }

    #[test]
    fn nfr5_a_closed_apps_pictures_do_not_outlive_the_renderer_as_empty_ones() {
        let start = Instant::now();
        let late = at(start, 100 * REST_LINGER.as_secs());
        let mut presence = resting(start);
        presence.task_event(&opened(7, "com.example.app", 10_101));
        presence.hold(vec![holder(40, "com.example.app", 10_101, true, true)]);
        presence.task_event(&TaskEvent::Removed { task_id: 7 });
        // Its process stays as a cache with its pictures: the renderer waits for it, and the
        // guest is told to clear it away.
        assert!(presence.renderer_wanted(late));
        assert_eq!(presence.kept(late).waits, [40]);
        // Opened again before that, it is not waited for; the pictures are still there.
        presence.guest_asked(late);
        assert_eq!(presence.kept(late), Kept::default());
        assert!(presence.renderer_wanted(late));
        // Its process ended, and its pictures with it.
        let later = late + REST_LINGER;
        presence.hold(vec![]);
        assert!(!presence.renderer_wanted(later));
    }

    #[test]
    fn nfr1_what_the_system_draws_with_does_not_keep_the_renderer() {
        let start = Instant::now();
        let late = at(start, 100 * REST_LINGER.as_secs());
        let mut presence = resting(start);
        // The settings run as the system's own user, as its server does.
        presence.task_event(&opened(7, "com.android.settings", 1_000));
        let system = vec![
            holder(10, "/system/bin/surfaceflinger", 1_000, true, true),
            holder(11, "system_server", 1_000, true, true),
            holder(12, "media.swcodec", 1_046, false, true),
            holder(13, AGENT_PACKAGE, 1_000, true, true),
            holder(14, &format!("{AGENT_PACKAGE}:remote"), 1_000, true, true),
        ];
        presence.hold(system.clone());
        assert!(!presence.renderer_wanted(late));
        assert_eq!(presence.kept(late), Kept::default());
        // With an app keeping it, the agent lets go of its own; the others go on.
        let mut held = system;
        held.push(holder(40, "com.android.settings", 1_000, true, false));
        presence.hold(held);
        assert!(presence.renderer_wanted(late));
        let kept = presence.kept(late);
        assert_eq!(kept.waits, [13]);
        assert_eq!(kept.by.len(), 1);
        assert_eq!(
            kept.describe(),
            "Android rests, and the graphics renderer stays for com.android.settings (pid 40, a \
             device); it waits for the processes [13] without a window"
        );
    }

    #[test]
    fn nfr1_a_stopped_android_keeps_no_renderer_for_what_its_apps_had() {
        let start = Instant::now();
        let mut presence = resting(start);
        presence.hold(vec![holder(40, "com.example.app", 10_101, true, true)]);
        presence.observe(Some(SessionState::Stopped), at(start, 5));
        assert!(!presence.renderer_wanted(at(start, 5 + STOP_LINGER.as_secs())));
    }

    #[test]
    fn nfr1_the_last_release_past_the_linger_rings_and_each_change_is_told_once() {
        let shared = SharedPresence::new();
        shared.connections_wait(true);
        shared.observe(Some(SessionState::Dozing));
        let (tx, told) = std::sync::mpsc::channel();
        shared.tell_kept(move |kept| {
            let _ = tx.send(kept.waits.clone());
        });
        assert_eq!(told.try_recv().unwrap(), [0u32; 0], "nothing yet");
        let app = holder(40, "com.example.app", 10_101, true, true);
        shared.hold(vec![app.clone()]);
        assert!(told.try_recv().is_err(), "the linger has not passed");

        // The linger's end is an event of its own: whoever follows it says so.
        let long_ago = Instant::now().checked_sub(REST_LINGER * 2).unwrap();
        shared.lock().phase = Phase::Resting {
            asked: Some(long_ago),
        };
        shared.settle();
        assert_eq!(told.try_recv().unwrap(), [40]);
        shared.settle();
        shared.hold(vec![app.clone()]);
        assert!(told.try_recv().is_err(), "the same again is no news");

        // A service that started again hears it again.
        shared.sync_tasks(&[]);
        assert_eq!(told.try_recv().unwrap(), [40]);

        let bell = crate::queue::Bell::new();
        shared.ring_on_change(&bell);
        let mut seen = 0;
        shared.hold(vec![]);
        assert!(bell.wait_until(&mut seen, Some(Instant::now())));
        assert!(!shared.renderer_wanted(), "the last holder went");
        assert_eq!(told.try_recv().unwrap(), [0u32; 0], "and it is taken back");
    }

    #[test]
    fn nfr1_a_linger_that_begins_anew_under_a_holder_wakes_the_supervisor_for_its_end() {
        let shared = SharedPresence::new();
        shared.connections_wait(true);
        shared.observe(Some(SessionState::Dozing));
        shared.hold(vec![holder(40, "com.example.app", 10_101, true, true)]);
        let long_ago = Instant::now().checked_sub(REST_LINGER * 2).unwrap();
        shared.lock().phase = Phase::Resting {
            asked: Some(long_ago),
        };
        assert_eq!(shared.wanted_changes_at(), None, "only the holder ends it");
        let bell = crate::queue::Bell::new();
        shared.ring_on_change(&bell);
        let mut seen = 0;
        // Were nobody woken, a holder that goes within the new linger would leave a renderer
        // nobody ends.
        shared.guest_asked();
        bell.wait_until(&mut seen, Some(Instant::now()));
        assert_eq!(seen, 1);
        assert!(shared.wanted_changes_at().is_some());
        shared.guest_asked();
        bell.wait_until(&mut seen, Some(Instant::now()));
        assert_eq!(seen, 1, "the end is only later");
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
