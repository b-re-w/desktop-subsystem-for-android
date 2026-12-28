//! A guest's session as the host sees it: where the guest is in its life, and the rules that
//! move it from one state to the next.
//!
//! [`Lifecycle`] keeps what those rules look at: whether any of the guest's windows is shown,
//! whether the guest's screen is on, whether its device is in deep idle, how far its boot has
//! got, whether its agent is there, what it cannot run without, whether it is frozen and
//! whether the host sleeps. It is told what happens and when, and says what follows: a new
//! [`SessionState`], and what the guest is to be told ([`Act`]). It reads no clock, starts no
//! guest and sends no message itself. The subsystem's session starts the guest, watches its
//! boot, speaks to it in the guest's own messages and carries out what the lifecycle says.
//!
//! The rules:
//!
//! - A session is `Starting` from its start until the guest has finished booting, its agent is
//!   there and nothing it cannot run without is missing. A guest that takes too long for one of
//!   them is `Stalled` ([`Overdue`]); it keeps running, and the session moves on by itself once
//!   the cause goes away.
//! - Once no window has been shown for the doze delay, the guest's screen goes off. Once its
//!   device is in deep idle with its screen off, the session is `Dozing`. The guest leaves deep
//!   idle for short maintenance windows while it dozes; the session stays `Dozing` through
//!   them, and leaves it only when the screen comes on.
//! - A shown window turns the screen on and makes the session `Active` at once, without
//!   waiting for the guest.
//! - A guest that has been `Dozing` for [`Timing::freeze_after`], when that is set, is frozen;
//!   by default it never is. A shown window thaws it and wakes it.
//! - Time frozen and time the host sleeps do not count towards any of the timers.

use std::fmt;
use std::time::{Duration, Instant};

/// Where the session is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionState {
    /// No guest is running.
    Stopped,
    /// The guest is being started, and has not yet finished booting with its agent connected.
    Starting,
    /// The guest has finished booting and the agent is connected.
    Active,
    /// No task window is visible and the guest is in Doze.
    Dozing,
    /// The guest's processes are frozen.
    Frozen,
    /// The guest is being stopped.
    Stopping,
    /// The guest runs but is not ready and has taken too long; the session says why. The
    /// session leaves this state by itself when the cause goes away.
    Stalled,
}

impl SessionState {
    /// Whether a guest runs in this state: from its start until it is being stopped.
    pub fn running(self) -> bool {
        matches!(
            self,
            SessionState::Starting
                | SessionState::Stalled
                | SessionState::Active
                | SessionState::Dozing
                | SessionState::Frozen
        )
    }
}

impl fmt::Display for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Which delay a running guest that is not ready has gone past.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestStall {
    /// The guest has not finished booting.
    BootUnfinished,
    /// The guest has finished booting, but its agent is not there.
    AgentUnreachable,
}

/// How long each of the lifecycle's waits lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How long the guest may take to finish booting before the session is `Stalled`.
    pub ready_timeout: Duration,
    /// How long a booted guest may be without its agent before the session is `Stalled`.
    pub agent_timeout: Duration,
    /// How long what the guest cannot run without may be missing, while it may still be on its
    /// way, before the session is `Stalled`.
    pub prerequisite_grace: Duration,
    /// How long a running guest may be without what it cannot run without before it is
    /// stopped.
    pub prerequisite_stop_after: Duration,
    /// How long no window may be shown before the guest's screen goes off.
    pub doze_delay: Duration,
    /// How long the guest stays in Doze before it is frozen; `None` never freezes it.
    pub freeze_after: Option<Duration>,
}

/// What follows from what the lifecycle was told, in the order it follows
/// ([`Lifecycle::take_acts`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// The session is in this state now. Each is one change, to be published as it comes.
    State(SessionState),
    /// The guest is to be told that its screen is on (`true`) or off.
    Screen(bool),
}

/// What keeps a running guest from being ready, and has lasted too long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overdue {
    /// What the guest cannot run without has been missing for the grace; the text is what the
    /// subsystem said of it.
    Prerequisite(String),
    /// The guest is late for `stall`, and has waited `waited` for it.
    Late { stall: GuestStall, waited: Duration },
}

/// What a look at the boot found ([`Lifecycle::check_boot`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootCheck {
    /// What the guest cannot run without has been missing long enough for the guest to be
    /// stopped, so that it does not keep failing. The text is what the subsystem said of it.
    Lost(String),
    /// Something keeps the guest from being ready and has lasted too long. The session is
    /// `Stalled` (the change is among the acts when it was not already).
    Overdue(Overdue),
    /// The guest became ready: the session is `Active`, or `Dozing` for a guest that has dozed
    /// all along.
    Ready,
    /// The cause of a stall went away, though the guest is not ready yet: the session is
    /// `Starting` again.
    Recovered,
    /// Nothing changed.
    Unchanged,
}

/// How long the host slept, and what follows for the guest ([`Lifecycle::host_woke`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slept {
    /// How long the host slept. None of it counts towards the lifecycle's timers.
    pub slept: Duration,
    /// Whether the guest's screen is to come back on, as it was before the host slept
    /// ([`Lifecycle::wake`]).
    pub wake: bool,
}

/// The lifecycle of one guest's session.
#[derive(Debug)]
pub struct Lifecycle {
    state: SessionState,
    /// Whether any of the guest's windows is shown, as last said. Kept across restarts.
    shown: bool,
    /// Since when no window has been shown, or since the agent connected if later.
    hidden_since: Instant,
    /// Whether the guest was last told its screen is on. An agent that connects takes it to be
    /// on.
    screen_on: bool,
    /// Since when the session has been `Dozing`, while its freeze timer counts.
    dozing_since: Option<Instant>,
    /// The agent's last word on whether the device is in deep idle. Unknown, so false, for a new
    /// agent.
    deep_idle: bool,
    /// Set when a stall interrupted Doze with the agent still there: how long the freeze timer
    /// had counted, if it was still counting. Time spent stalled does not count.
    stall_doze: Option<Option<Duration>>,
    /// When the guest was frozen, while it is. Nothing runs in it then, so that time does not
    /// count against it.
    frozen_at: Option<Instant>,
    /// While the host sleeps: when it said it would, and whether the guest's screen was on.
    host_asleep: Option<(Instant, bool)>,
    /// When the guest was started.
    started_at: Instant,
    /// When the guest said it had finished booting.
    boot_completed_at: Option<Instant>,
    /// Whether the guest says its agent is there.
    agent_connected: bool,
    /// When the guest said its agent had gone.
    agent_lost_at: Option<Instant>,
    /// Since when something the guest cannot run without is missing, and what the subsystem
    /// said of it.
    prerequisite_missing: Option<(Instant, String)>,
    /// The guest runs while some of its system is still on its way to this computer. It is not up before that is
    /// there: a guest that was up once starts without a connection too.
    awaits_files: bool,
    /// What follows from what the lifecycle was told, until it is taken.
    acts: Vec<Act>,
}

/// Adds `after` to `base`, or `None` when that is beyond what the clock can say, as for a delay
/// of "never".
fn later(base: Instant, after: Duration) -> Option<Instant> {
    base.checked_add(after)
}

impl Lifecycle {
    /// A session with no guest running, at `now`: no window shown, and a screen taken to be on.
    pub fn new(now: Instant) -> Lifecycle {
        Lifecycle {
            state: SessionState::Stopped,
            shown: false,
            hidden_since: now,
            screen_on: true,
            dozing_since: None,
            deep_idle: false,
            stall_doze: None,
            frozen_at: None,
            host_asleep: None,
            started_at: now,
            boot_completed_at: None,
            agent_connected: false,
            agent_lost_at: None,
            prerequisite_missing: None,
            awaits_files: false,
            acts: Vec::new(),
        }
    }

    /// Where the session is now.
    pub fn state(&self) -> SessionState {
        self.state
    }

    /// Whether a guest runs ([`SessionState::running`]).
    pub fn running(&self) -> bool {
        self.state.running()
    }

    /// Whether any of the guest's windows is shown, as last said.
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// Whether the guest was last told its screen is on.
    pub fn screen_on(&self) -> bool {
        self.screen_on
    }

    /// Whether the guest's device is in deep idle, as its agent last said.
    pub fn deep_idle(&self) -> bool {
        self.deep_idle
    }

    /// Whether the guest says its agent is there.
    pub fn agent_connected(&self) -> bool {
        self.agent_connected
    }

    /// Whether the guest of this start has said it finished booting.
    pub fn booted(&self) -> bool {
        self.boot_completed_at.is_some()
    }

    /// When the guest was started, moved on by the time it was frozen and the host slept.
    pub fn started_at(&self) -> Instant {
        self.started_at
    }

    /// Whether the host sleeps, as far as the lifecycle was told.
    pub fn host_asleep(&self) -> bool {
        self.host_asleep.is_some()
    }

    /// Whether something the guest cannot run without is missing.
    pub fn prerequisite_missing(&self) -> bool {
        self.prerequisite_missing.is_some()
    }

    /// What follows from what the lifecycle was told since the last call, in order.
    pub fn take_acts(&mut self) -> Vec<Act> {
        std::mem::take(&mut self.acts)
    }

    fn enter(&mut self, state: SessionState) {
        self.state = state;
        self.acts.push(Act::State(state));
    }

    fn screen_off(&mut self) {
        if self.screen_on {
            self.screen_on = false;
            self.acts.push(Act::Screen(false));
        }
    }

    /// Moves what the boot timers count from past a pause of length `paused` (a freeze, the
    /// host's sleep), so the guest has the time it had left before it.
    fn discount(&mut self, paused: Duration) {
        self.started_at += paused;
        if let Some(booted) = &mut self.boot_completed_at {
            *booted += paused;
        }
        if let Some(lost) = &mut self.agent_lost_at {
            *lost += paused;
        }
        if let Some((since, _)) = &mut self.prerequisite_missing {
            *since += paused;
        }
    }

    /// A start begins: the session is `Starting`, and nothing of the last boot counts. Its
    /// timers count from [`Lifecycle::launched`].
    pub fn starting(&mut self) {
        self.enter(SessionState::Starting);
        self.boot_completed_at = None;
        self.agent_connected = false;
        self.agent_lost_at = None;
        self.prerequisite_missing = None;
        self.awaits_files = false;
        self.deep_idle = false;
        self.stall_doze = None;
        self.frozen_at = None;
    }

    /// Whether some of the guest's system is still on its way to this computer, at `now`. Meanwhile the guest is not
    /// late, whatever it waits for, and its boot timers count from when all is there.
    pub fn awaits_files(&mut self, is_so: bool, now: Instant) {
        if std::mem::replace(&mut self.awaits_files, is_so) && !is_so {
            self.started_at = now;
            self.boot_completed_at = self.boot_completed_at.map(|_| now);
        }
    }

    /// Before the guest is launched, what it cannot run without is there: a start that had
    /// stalled waiting for it is `Starting` again.
    pub fn prerequisite_ready(&mut self) {
        if self.state == SessionState::Stalled {
            self.enter(SessionState::Starting);
        }
    }

    /// Before the guest is launched, what it cannot run without is still missing after
    /// `waited`: past the grace the start is `Stalled`.
    pub fn prerequisite_awaited(&mut self, waited: Duration, timing: &Timing) {
        if self.state == SessionState::Starting && waited >= timing.prerequisite_grace {
            self.enter(SessionState::Stalled);
        }
    }

    /// The guest was launched at `now`: the boot timers count from here.
    pub fn launched(&mut self, now: Instant) {
        self.started_at = now;
    }

    /// The guest is being stopped. Said again for a stop that failed.
    pub fn stopping(&mut self) {
        self.enter(SessionState::Stopping);
    }

    /// No guest runs any more.
    pub fn stopped(&mut self) {
        self.enter(SessionState::Stopped);
    }

    /// The guest's control daemon connected at `now`. Its agent takes the screen to be on, and
    /// the doze delay counts from here. The session stays as it is until the guest is ready.
    pub fn daemon_connected(&mut self, now: Instant) {
        self.screen_on = true;
        self.hidden_since = now;
        self.dozing_since = None;
    }

    /// The guest says it has finished booting. True the first time it says so for this start.
    pub fn boot_finished(&mut self, now: Instant) -> bool {
        if self.boot_completed_at.is_some() {
            return false;
        }
        self.boot_completed_at = Some(now);
        true
    }

    /// The guest says whether its agent is there. False when that is what it said last, and
    /// nothing changes. A new agent takes the screen to be on, so what the last one said of deep
    /// idle is over.
    pub fn agent(&mut self, connected: bool, now: Instant) -> bool {
        if connected == self.agent_connected {
            return false;
        }
        self.agent_connected = connected;
        self.deep_idle = false;
        self.stall_doze = None;
        self.agent_lost_at = if connected { None } else { Some(now) };
        true
    }

    /// What the subsystem says the guest cannot run without and is missing now (`None` when
    /// nothing is), at `now`. The time it has been missing counts from when it was first
    /// missing.
    pub fn prerequisite(&mut self, missing: Option<String>, now: Instant) {
        self.prerequisite_missing = missing.map(|why| {
            let since = self
                .prerequisite_missing
                .as_ref()
                .map_or(now, |(since, _)| *since);
            (since, why)
        });
    }

    /// Whether any of the guest's windows is shown, at `now`. True when a window shown again is
    /// to wake the running guest: the subsystem thaws a frozen guest ([`Lifecycle::thawed`]) and
    /// then calls [`Lifecycle::wake`].
    pub fn windows_shown(&mut self, shown: bool, now: Instant) -> bool {
        if shown == self.shown {
            return false;
        }
        self.shown = shown;
        if !shown {
            self.hidden_since = now;
            return false;
        }
        self.running()
    }

    /// The user did something at `at` that opens on a screen that is on (a click on a
    /// notification, a press in a widget), or a program used an app then: the doze delay counts
    /// from there, unless it already counts from something later.
    pub fn touched(&mut self, at: Instant) {
        self.hidden_since = self.hidden_since.max(at);
    }

    /// Turns the guest's screen on and makes a dozing or frozen session `Active`. The session
    /// does not wait for the guest to leave Doze: the screen coming on is what ends it. A frozen
    /// guest is thawed first ([`Lifecycle::thawed`]).
    pub fn wake(&mut self) {
        if !self.screen_on {
            self.screen_on = true;
            self.deep_idle = false;
            self.stall_doze = None;
            self.acts.push(Act::Screen(true));
        }
        self.dozing_since = None;
        if matches!(self.state, SessionState::Dozing | SessionState::Frozen) {
            self.enter(SessionState::Active);
        }
    }

    /// The subsystem resumed the frozen guest at `now`. The time it was frozen does not count
    /// towards the boot timers. The state is the caller's next step: [`Lifecycle::wake`],
    /// [`Lifecycle::back_to_doze`] or a stop.
    pub fn thawed(&mut self, now: Instant) {
        if let Some(frozen_at) = self.frozen_at.take() {
            self.discount(now.saturating_duration_since(frozen_at));
        }
    }

    /// A guest thawed at `now` only to do some work, with its screen left off: it stays in
    /// Doze, and its freeze timer counts again from here.
    pub fn back_to_doze(&mut self, now: Instant) {
        self.dozing_since = Some(now);
        self.enter(SessionState::Dozing);
    }

    /// Whether the session may be frozen now. `Ok(true)` when the subsystem is to freeze the
    /// guest and then say so ([`Lifecycle::frozen`]); the guest's screen goes off first, so it
    /// wakes as a device whose screen comes on. `Ok(false)` when it is frozen already, and the
    /// state it is in when it cannot be frozen.
    pub fn freezing(&mut self) -> Result<bool, SessionState> {
        match self.state {
            SessionState::Frozen => return Ok(false),
            SessionState::Active | SessionState::Dozing => {}
            other => return Err(other),
        }
        self.screen_off();
        Ok(true)
    }

    /// The subsystem froze the guest at `now`.
    pub fn frozen(&mut self, now: Instant) {
        self.frozen_at = Some(now);
        self.dozing_since = None;
        self.enter(SessionState::Frozen);
    }

    /// Freezing the dozing guest failed: it is tried once per stay in Doze, not again at every
    /// look.
    pub fn freeze_failed(&mut self) {
        self.dozing_since = None;
    }

    /// Moves the lifecycle on with time, at `now`: the screen goes off once no window has been
    /// shown for the doze delay. True when a guest in Doze is due to be frozen
    /// ([`Lifecycle::freezing`]). Nothing moves on while the host sleeps.
    pub fn tick(&mut self, now: Instant, timing: &Timing) -> bool {
        if self.host_asleep.is_some() {
            return false;
        }
        match self.state {
            SessionState::Active
                if !self.shown
                    && self.screen_on
                    && now.duration_since(self.hidden_since) >= timing.doze_delay =>
            {
                self.screen_off();
                false
            }
            SessionState::Dozing => match (timing.freeze_after, self.dozing_since) {
                (Some(after), Some(since)) => now.duration_since(since) >= after,
                _ => false,
            },
            _ => false,
        }
    }

    /// The agent says at `now` whether the guest's device is in deep idle. The session becomes
    /// `Dozing` once the device is in deep idle with its screen off.
    pub fn guest_idle(&mut self, idle: bool, now: Instant) {
        if idle && !self.screen_on && self.state == SessionState::Active {
            self.dozing_since = Some(now);
            self.enter(SessionState::Dozing);
        }
        self.deep_idle = idle;
    }

    /// What keeps the running guest from being ready and has lasted too long at `now`, if
    /// anything.
    pub fn overdue(&self, now: Instant, timing: &Timing) -> Option<Overdue> {
        if let Some((since, why)) = &self.prerequisite_missing {
            if now.duration_since(*since) >= timing.prerequisite_grace {
                return Some(Overdue::Prerequisite(why.clone()));
            }
        }
        if self.awaits_files {
            return None;
        }
        let (stall, waited, limit) = match self.boot_completed_at {
            None => (
                GuestStall::BootUnfinished,
                now.duration_since(self.started_at),
                timing.ready_timeout,
            ),
            Some(_) if self.agent_connected => return None,
            Some(booted) => (
                GuestStall::AgentUnreachable,
                now.duration_since(self.agent_lost_at.map_or(booted, |lost| lost.max(booted))),
                timing.agent_timeout,
            ),
        };
        (waited >= limit).then_some(Overdue::Late { stall, waited })
    }

    /// Moves the running session on with what the guest last said, at `now`. A frozen guest is
    /// left as it is.
    pub fn check_boot(&mut self, now: Instant, timing: &Timing) -> BootCheck {
        if self.state == SessionState::Frozen {
            return BootCheck::Unchanged;
        }
        if let Some((since, why)) = &self.prerequisite_missing {
            if now.duration_since(*since) >= timing.prerequisite_stop_after {
                return BootCheck::Lost(why.clone());
            }
        }
        if let Some(overdue) = self.overdue(now, timing) {
            if self.state != SessionState::Stalled {
                if self.state == SessionState::Dozing && self.agent_connected {
                    self.stall_doze =
                        Some(self.dozing_since.map(|since| now.duration_since(since)));
                }
                self.dozing_since = None;
                self.enter(SessionState::Stalled);
            }
            return BootCheck::Overdue(overdue);
        }
        let ready = self.boot_completed_at.is_some()
            && self.agent_connected
            && self.prerequisite_missing.is_none()
            && !self.awaits_files;
        match self.state {
            SessionState::Starting | SessionState::Stalled if ready => {
                // The doze delay counts from here when no window is shown.
                self.hidden_since = now;
                let doze = self.stall_doze.take();
                if !self.screen_on && (doze.is_some() || self.deep_idle) {
                    // The guest has dozed all along. A timer that had given up stays given up.
                    self.dozing_since = match doze {
                        Some(counted) => {
                            counted.map(|counted| now.checked_sub(counted).unwrap_or(now))
                        }
                        None => Some(now),
                    };
                    self.enter(SessionState::Dozing);
                } else {
                    self.enter(SessionState::Active);
                }
                BootCheck::Ready
            }
            SessionState::Stalled => {
                self.enter(SessionState::Starting);
                BootCheck::Recovered
            }
            _ => BootCheck::Unchanged,
        }
    }

    /// The host is about to sleep, at `now`. A guest that is up has its screen turned off.
    /// True when the guest is there to be asked to put its data on disk first; false when no
    /// guest runs, or a frozen one, which runs nothing that could write.
    pub fn host_sleeping(&mut self, now: Instant) -> bool {
        if self.host_asleep.is_none() {
            self.host_asleep = Some((now, self.screen_on));
        }
        match self.state {
            SessionState::Active | SessionState::Dozing => {
                self.screen_off();
                true
            }
            SessionState::Starting | SessionState::Stalled => true,
            _ => false,
        }
    }

    /// The host woke at `now`. The time it slept does not count towards any timer. `None` when
    /// the lifecycle was not told it slept.
    pub fn host_woke(&mut self, now: Instant) -> Option<Slept> {
        let (slept_at, screen_was_on) = self.host_asleep.take()?;
        let slept = now.saturating_duration_since(slept_at);
        self.discount(slept);
        self.hidden_since += slept;
        if let Some(since) = &mut self.dozing_since {
            *since += slept;
        }
        if let Some(frozen_at) = &mut self.frozen_at {
            *frozen_at += slept;
        }
        let wake = screen_was_on
            && !self.screen_on
            && matches!(self.state, SessionState::Active | SessionState::Dozing);
        Some(Slept { slept, wake })
    }

    /// The host woke while no guest ran, or one still starting: nothing of the sleep is kept.
    pub fn forget_sleep(&mut self) {
        self.host_asleep = None;
    }

    /// The earliest moment one of the lifecycle's own deadlines falls, if any does: what
    /// [`Lifecycle::check_boot`] and [`Lifecycle::tick`] act on once it has come. A boot
    /// deadline that came before `ticked_at`, the last look, was acted on then and stays behind
    /// until something changes, so it is left out.
    pub fn next_deadline(&self, ticked_at: Instant, timing: &Timing) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut at = |when: Option<Instant>| {
            if let Some(when) = when {
                next = Some(next.map_or(when, |next| next.min(when)));
            }
        };
        let fresh = |when: Option<Instant>| when.filter(|when| *when > ticked_at);
        // The boot, which a frozen guest skips.
        if self.state != SessionState::Frozen {
            if let Some((since, _)) = &self.prerequisite_missing {
                at(fresh(later(*since, timing.prerequisite_grace)));
                at(fresh(later(*since, timing.prerequisite_stop_after)));
            }
            match self.boot_completed_at {
                _ if self.awaits_files => {}
                None => at(fresh(later(self.started_at, timing.ready_timeout))),
                Some(booted) if !self.agent_connected => {
                    let since = self.agent_lost_at.map_or(booted, |lost| lost.max(booted));
                    at(fresh(later(since, timing.agent_timeout)));
                }
                Some(_) => {}
            }
        }
        // The screen and the freeze, which wait while the host sleeps.
        if self.host_asleep.is_none() {
            match self.state {
                SessionState::Active if !self.shown && self.screen_on => {
                    at(later(self.hidden_since, timing.doze_delay));
                }
                SessionState::Dozing => {
                    if let (Some(after), Some(since)) = (timing.freeze_after, self.dozing_since) {
                        at(later(since, after));
                    }
                }
                _ => {}
            }
        }
        next
    }
}
