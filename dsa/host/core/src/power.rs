//! The host computer's power, as the guests see it.
//!
//! A guest has no battery of its own. The host reads its own power (AC or battery, the
//! charge, battery saver) through the platform and hands it to every running Android. There the
//! health HAL reports it as the device's battery and the agent follows its battery saver, so
//! apps and Doze behave as they would on a device running on that power.
//!
//! The host's sleep travels the same way: before the host sleeps every running Android is
//! told and puts its data on disk, and when it wakes each one has its clock set and returns
//! to the state it had ([`PowerHub::host_sleeping`], [`PowerHub::host_woke`]).
//!
//! The host's memory travels the same way: when the host runs short of memory, every running
//! Android is told, and gives back what it can spare, cached app processes first (see
//! [`MemoryPressure`]).
//!
//! Nothing reads the host's memory on a timer. It is read when the platform's own low and high
//! memory signals change ([`MemorySignal`]), and at each moment DSA itself changes how much
//! memory it uses ([`MemoryMoment`]): sessions and the hub name those moments, and the
//! platform, which alone can read the memory, is asked for a reading then
//! ([`PowerHub::on_memory_moment`], [`follow_memory`]).

use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use crate::queue::Bell;
use crate::session::Session;

pub use dsx_hal::power::{
    follow_memory, HostMemorySource, MemoryFollow, MemoryPressure, MemoryReads, MemorySignal,
    MemoryWake, PowerReports, PowerState, SleepEvent, CLEAR_PERCENT, LOW_PERCENT,
    OTHER_WAKE_READ_GAP, SLEEP_WAIT,
};

/// A moment when DSA itself changes how much of the host's memory it uses. The host's memory
/// is read at each one, so a change DSA makes is weighed at once rather than at a later turn
/// of a timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryMoment {
    /// An app's window opened: its app is starting or came back.
    WindowOpened,
    /// An app's window closed: its app ends and its memory goes back.
    WindowClosed,
    /// The guest was given more memory.
    GuestGrew,
    /// The guest gave memory back.
    GuestShrank,
    /// The guest reported how much memory it has.
    GuestMemoryReport,
    /// The guest went into Doze.
    DozeEntered,
    /// The guest left Doze.
    DozeLeft,
    /// A guest's VM is starting.
    VmStarted,
    /// A guest's VM stopped, and its memory went back.
    VmStopped,
    /// The host woke from sleep, after which every program's memory may be elsewhere.
    HostWoke,
}

impl MemoryMoment {
    /// The moment a session's change from `from` to `to` is, if it is one.
    pub fn for_state_change(
        from: crate::session::SessionState,
        to: crate::session::SessionState,
    ) -> Option<MemoryMoment> {
        use crate::session::SessionState;
        if from == to {
            return None;
        }
        match (from, to) {
            (_, SessionState::Dozing) => Some(MemoryMoment::DozeEntered),
            (SessionState::Dozing, _) => Some(MemoryMoment::DozeLeft),
            (_, SessionState::Starting) => Some(MemoryMoment::VmStarted),
            (_, SessionState::Stopped) => Some(MemoryMoment::VmStopped),
            _ => None,
        }
    }
}

/// What the platform does at a [`MemoryMoment`]: asks for a reading of the host's memory. It
/// must not wait for the reading, as it runs on the session's thread.
pub type MemoryMomentHook = Arc<dyn Fn(MemoryMoment) + Send + Sync>;

/// Hands the host's power, and whether the host is short of memory, to every Android the
/// service runs: the latest state to each new one, and every change to all of them.
#[derive(Default)]
pub struct PowerHub {
    inner: Mutex<HubState>,
    /// What the platform does at a [`MemoryMoment`], once it has said, and the bells that ring
    /// at some of them. Shared with every attached session, which looks them up at each
    /// moment, so a session attached before the platform has said still reaches them.
    moments: Arc<Moments>,
}

/// What happens at each [`MemoryMoment`]: the platform's hook ([`PowerHub::on_memory_moment`])
/// and the bells that follow some of the moments ([`PowerHub::ring_on_memory_moments`]).
#[derive(Default)]
struct Moments {
    hook: Mutex<Option<MemoryMomentHook>>,
    bells: Mutex<Vec<(Vec<MemoryMoment>, Bell)>>,
}

#[derive(Default)]
struct HubState {
    latest: Option<PowerState>,
    memory_low: bool,
    sessions: Vec<Weak<Session>>,
}

impl PowerHub {
    pub fn new() -> PowerHub {
        PowerHub::default()
    }

    /// Follows `session` from now on, and hands it the latest state at once. The hub keeps
    /// no session alive: one that is dropped is forgotten.
    pub fn attach(&self, session: &Arc<Session>) {
        let moments = Arc::clone(&self.moments);
        session.on_memory_moment(Arc::new(move |moment| ask(&moments, moment)));
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.sessions.push(Arc::downgrade(session));
        if let Some(state) = inner.latest {
            session.set_power(state);
        }
        if inner.memory_low {
            session.host_memory_low(true);
        }
    }

    /// Records the host's power and hands it to every session, unless it did not change.
    pub fn update(&self, state: PowerState) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.latest == Some(state) {
            return;
        }
        inner.latest = Some(state);
        inner.sessions.retain(|session| match session.upgrade() {
            Some(session) => {
                session.set_power(state);
                true
            }
            None => false,
        });
    }

    /// Records whether the host is short of memory and tells every session, unless it did not
    /// change.
    pub fn update_memory(&self, low: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.memory_low == low {
            return;
        }
        inner.memory_low = low;
        inner.sessions.retain(|session| match session.upgrade() {
            Some(session) => {
                session.host_memory_low(low);
                true
            }
            None => false,
        });
    }

    /// Says that the host is about to sleep, to every session, and waits until each guest has
    /// put its data on disk, for at most `wait` in all. Returns whether every guest answered in
    /// time. The host's platform calls this from its suspend notification, which Windows (and
    /// the other hosts) give only a short time.
    pub fn host_sleeping(&self, wait: Duration) -> bool {
        let answers: Vec<_> = self
            .live_sessions()
            .iter()
            .map(|session| session.host_sleeping())
            .collect();
        let deadline = Instant::now() + wait;
        let mut all = true;
        for answer in answers {
            let left = deadline.saturating_duration_since(Instant::now());
            match answer.recv_timeout(left) {
                Ok(()) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => all = false,
            }
        }
        all
    }

    /// Hands one of the host's sleep notifications to every session, as every host does: before
    /// the host sleeps each guest puts its data on disk, waited for at most [`SLEEP_WAIT`] in
    /// all; when it wakes each guest has its clock set to the host's. Returns whether the
    /// sleep's wait ended with every guest's answer (always true on waking).
    pub fn on_sleep_event(&self, event: SleepEvent) -> bool {
        match event {
            SleepEvent::Sleeping => {
                eprintln!("power: the computer is going to sleep");
                let answered = self.host_sleeping(SLEEP_WAIT);
                if !answered {
                    eprintln!(
                        "power: an Android did not say its data was written within {} s; the \
                         computer sleeps anyway",
                        SLEEP_WAIT.as_secs()
                    );
                }
                answered
            }
            SleepEvent::Woke => {
                eprintln!("power: the computer woke");
                self.host_woke(SystemTime::now());
                true
            }
        }
    }

    /// Says that the host woke, its wall clock reading `wall_clock`, to every session, and asks
    /// for a reading of the host's memory.
    pub fn host_woke(&self, wall_clock: SystemTime) {
        for session in self.live_sessions() {
            session.host_woke(wall_clock);
        }
        self.memory_moment(MemoryMoment::HostWoke);
    }

    /// What the platform does at each [`MemoryMoment`] from now on: ask for a reading of the
    /// host's memory, without waiting for it.
    pub fn on_memory_moment(&self, hook: impl Fn(MemoryMoment) + Send + Sync + 'static) {
        *self.moments.hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
    }

    /// Rings `bell` at each of `moments` from now on, for a thread that acts on them besides
    /// the platform's hook (the service's memory log). A closed bell is let go at the next
    /// moment.
    pub fn ring_on_memory_moments(&self, moments: &[MemoryMoment], bell: Bell) {
        self.moments
            .bells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((moments.to_vec(), bell));
    }

    /// Says that DSA changed how much memory it uses, so the platform reads the host's memory.
    pub fn memory_moment(&self, moment: MemoryMoment) {
        ask(&self.moments, moment);
    }

    /// The sessions still alive, forgetting those that are not.
    fn live_sessions(&self) -> Vec<Arc<Session>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut live = Vec::new();
        inner.sessions.retain(|session| match session.upgrade() {
            Some(session) => {
                live.push(session);
                true
            }
            None => false,
        });
        live
    }

    /// Whether the host was last said to be short of memory.
    pub fn memory_low(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .memory_low
    }

    /// The latest state recorded.
    pub fn latest(&self) -> Option<PowerState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).latest
    }
}

/// Hands `moment` to the platform's hook, if it has given one, and rings the bells that follow
/// it. The hook runs outside the lock, so it may take its time without holding up another
/// moment.
fn ask(moments: &Moments, moment: MemoryMoment) {
    {
        let mut bells = moments.bells.lock().unwrap_or_else(|e| e.into_inner());
        bells.retain(|(_, bell)| !bell.is_closed());
        for (followed, bell) in bells.iter() {
            if followed.contains(&moment) {
                bell.ring();
            }
        }
    }
    let hook = moments
        .hook
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(hook) = hook {
        hook(moment);
    }
}

/// The platform's power adapter in the shared device layer hands its readings to the hub.
impl PowerReports for PowerHub {
    fn update(&self, state: PowerState) {
        PowerHub::update(self, state);
    }

    fn update_memory(&self, low: bool) {
        PowerHub::update_memory(self, low);
    }

    fn on_sleep_event(&self, event: SleepEvent) -> bool {
        PowerHub::on_sleep_event(self, event)
    }

    fn on_memory_moment(&self, hook: Box<dyn Fn() + Send + Sync>) {
        PowerHub::on_memory_moment(self, move |_| hook());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr2_doze_and_the_vms_start_and_stop_are_memory_moments() {
        use crate::session::SessionState::*;
        let moment = MemoryMoment::for_state_change;
        assert_eq!(moment(Active, Dozing), Some(MemoryMoment::DozeEntered));
        assert_eq!(moment(Dozing, Active), Some(MemoryMoment::DozeLeft));
        assert_eq!(moment(Dozing, Frozen), Some(MemoryMoment::DozeLeft));
        assert_eq!(moment(Stopped, Starting), Some(MemoryMoment::VmStarted));
        assert_eq!(moment(Stopping, Stopped), Some(MemoryMoment::VmStopped));
        assert_eq!(moment(Starting, Active), None);
        assert_eq!(moment(Active, Active), None);
    }

    #[test]
    fn nfr2_the_hosts_waking_asks_for_a_reading() {
        let hub = PowerHub::new();
        let moments = Arc::new(Mutex::new(Vec::new()));
        {
            let moments = Arc::clone(&moments);
            hub.on_memory_moment(move |moment| moments.lock().unwrap().push(moment));
        }
        hub.host_woke(SystemTime::now());
        hub.memory_moment(MemoryMoment::WindowOpened);
        assert_eq!(
            *moments.lock().unwrap(),
            [MemoryMoment::HostWoke, MemoryMoment::WindowOpened]
        );
    }
}
