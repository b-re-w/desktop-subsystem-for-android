//! The host's game controllers for the user's Android: [`follow_events`] and [`hear`], which
//! carry them over the local API, and what a window's key map hears of them ([`PadChanges`]).
//!
//! The controllers themselves, their table, the hub and the rules every host shares are in the
//! shared device layer, re-exported here with the rest of it.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use dsa_transport::{Closer, Connector, Stop};

use crate::host_api::GamepadStream;
use crate::host_api::{ClientError, GamepadSender, HostApiClient};

pub use dsx_hal::gamepads::*;

/// How often [`hear`] reads a connected controller where the platform cannot tell when one
/// sends input: a little faster than a game's frames.
pub const POLL: Duration = Duration::from_millis(8);

/// How long [`follow_events`] waits for the service to answer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// Where a [`Link`] sends the controllers: the service's connection.
pub trait PadSink {
    fn report(&mut self, inventory: &[GamepadReport]) -> Result<(), ClientError>;
    fn send(&mut self, event: &GamepadEvent) -> Result<(), ClientError>;
}

impl PadSink for GamepadStream {
    fn report(&mut self, inventory: &[GamepadReport]) -> Result<(), ClientError> {
        GamepadStream::report(self, inventory)
    }
    fn send(&mut self, event: &GamepadEvent) -> Result<(), ClientError> {
        GamepadStream::send(self, event)
    }
}

impl PadSink for GamepadSender {
    fn report(&mut self, inventory: &[GamepadReport]) -> Result<(), ClientError> {
        GamepadSender::report(self, inventory)
    }
    fn send(&mut self, event: &GamepadEvent) -> Result<(), ClientError> {
        GamepadSender::send(self, event)
    }
}

/// One connection's carrying of the controllers ([`follow_events`]): which controllers Android
/// has, the user's choices, the list the Games page sees, and the rumbles playing.
pub struct Link {
    table: GamepadTable,
    rumbling: Vec<(u32, Instant)>,
    not_in_android: Vec<String>,
    /// What the Games page was told last, and when.
    reported: Option<(Vec<GamepadReport>, Instant)>,
    /// Whether a change of state waits to be told the Games page (at most every
    /// [`INVENTORY_STATE_EVERY`]).
    report_waiting: bool,
    /// The controllers as read last.
    read: Vec<(GamepadInfo, GamepadState, GamepadDetails)>,
}

impl Default for Link {
    fn default() -> Link {
        Link::new()
    }
}

impl Link {
    /// A new connection knows no controller, and no choice until the service says.
    pub fn new() -> Link {
        Link {
            table: GamepadTable::new(),
            rumbling: Vec::new(),
            not_in_android: Vec::new(),
            reported: None,
            report_waiting: false,
            read: Vec::new(),
        }
    }

    /// The controllers read now: the Games page hears of them when [`inventory_due`] says,
    /// and Android of every change of those the user gives it. `active` says whether a window
    /// of the user's Android is in front. An error means the connection has ended.
    pub fn pads(
        &mut self,
        read: Vec<(GamepadInfo, GamepadState, GamepadDetails)>,
        active: bool,
        sink: &mut dyn PadSink,
        log: &dyn Fn(&str),
    ) -> Result<(), ClientError> {
        self.read = read;
        self.carry(active, sink, log)
    }

    /// Tells the service again what the controllers read last say now (after the user's
    /// choices changed, a window came in front, or a held report's time came).
    pub fn carry(
        &mut self,
        active: bool,
        sink: &mut dyn PadSink,
        log: &dyn Fn(&str),
    ) -> Result<(), ClientError> {
        let inventory: Vec<GamepadReport> = self
            .read
            .iter()
            .map(|(info, state, details)| GamepadReport {
                info: info.clone(),
                details: details.clone(),
                android: !self.not_in_android.contains(&details.key),
                state: *state,
            })
            .collect();
        let since = self
            .reported
            .as_ref()
            .map_or(Duration::MAX, |(_, at)| at.elapsed());
        let last = self.reported.as_ref().map(|(list, _)| list.as_slice());
        if inventory_due(last, &inventory, since) {
            sink.report(&inventory)?;
            self.reported = Some((inventory, Instant::now()));
            self.report_waiting = false;
        } else {
            self.report_waiting = last.is_some_and(|last| last != inventory.as_slice());
        }
        let now = given_to_android(&self.read, &self.not_in_android);
        for event in changes(&self.table.connected(), &now, active) {
            match &event {
                GamepadEvent::Connected(info) => log(&format!("gamepads: {} connected", info.name)),
                GamepadEvent::Disconnected { pad_id } => {
                    log(&format!("gamepads: controller {pad_id} disconnected"))
                }
                GamepadEvent::State(_) => {}
            }
            if self.table.apply(&event) {
                sink.send(&event)?;
            }
        }
        Ok(())
    }

    /// What the service sent: a rumble to play, the user's choices (true when they changed,
    /// and the controllers are to be carried again), or the Games page's test. `rumble` runs a
    /// controller's motors.
    pub fn message(
        &mut self,
        message: FromService,
        rumble: &mut dyn FnMut(u32, u16, u16),
        log: &dyn Fn(&str),
    ) -> bool {
        let effect = match message {
            FromService::Rumble(effect) => self
                .table
                .connected()
                .contains(&effect.pad_id)
                .then_some(effect),
            FromService::Choices(keys) => {
                let changed = keys != self.not_in_android;
                if changed {
                    log(&format!(
                        "gamepads: {} controller(s) kept away from Android",
                        keys.len()
                    ));
                }
                self.not_in_android = keys;
                return changed;
            }
            // The test runs on the controller the page names, whether Android has it or not,
            // and never longer than a moment.
            FromService::TestRumble {
                key,
                strong,
                weak,
                duration_ms,
            } => self
                .read
                .iter()
                .find(|(_, _, details)| details.key == key)
                .filter(|(info, _, _)| info.rumble)
                .map(|(info, _, _)| GamepadRumble {
                    pad_id: info.pad_id,
                    strong,
                    weak,
                    duration_ms: duration_ms.clamp(1, MAX_TEST_RUMBLE_MS),
                }),
        };
        if let Some(effect) = effect {
            rumble(effect.pad_id, effect.strong, effect.weak);
            self.rumbling.retain(|(pad_id, _)| *pad_id != effect.pad_id);
            let playing = effect.strong > 0 || effect.weak > 0;
            if playing && effect.duration_ms > 0 {
                let length = Duration::from_millis(effect.duration_ms.into());
                self.rumbling.push((effect.pad_id, Instant::now() + length));
            }
        }
        false
    }

    /// Stops the rumbles whose time is over at `now`.
    pub fn expire(&mut self, now: Instant, rumble: &mut dyn FnMut(u32, u16, u16)) {
        self.rumbling.retain(|(pad_id, until)| {
            if now >= *until {
                rumble(*pad_id, 0, 0);
                false
            } else {
                true
            }
        });
    }

    /// When something is next due: a rumble's end, or a held report to the Games page.
    pub fn next_due(&self) -> Option<Instant> {
        let report = self
            .report_waiting
            .then(|| {
                self.reported
                    .as_ref()
                    .map(|(_, at)| *at + INVENTORY_STATE_EVERY)
            })
            .flatten();
        self.rumbling
            .iter()
            .map(|(_, until)| *until)
            .chain(report)
            .min()
    }

    /// The connection ended: nothing keeps rumbling once nobody can stop it.
    pub fn end(self, rumble: &mut dyn FnMut(u32, u16, u16)) {
        for (pad_id, _) in self.rumbling {
            rumble(pad_id, 0, 0);
        }
    }
}

/// What `source` reads now, each controller with what the Games page shows of it.
fn source_read(source: &mut dyn GamepadSource) -> Vec<(GamepadInfo, GamepadState, GamepadDetails)> {
    source
        .read()
        .into_iter()
        .map(|(info, state)| {
            let details = source.details(&info);
            (info, state, details)
        })
        .collect()
}

/// What a platform that hears its controllers tells [`follow_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PadSignal {
    /// The controllers connected now, each with its state and what the Games page shows of it,
    /// after any of them came, went or changed.
    Pads(Vec<(GamepadInfo, GamepadState, GamepadDetails)>),
    /// Whether the controllers reach Android ([`controllers_reach_android`]) changed.
    Active(bool),
}

enum Wake {
    Signal(PadSignal),
    Service(u64, FromService),
    Ended(u64, String),
    /// The owner stopped the carrier.
    Stopped,
}

/// Where a platform that hears its controllers sends what it hears, from any thread; made by
/// [`pad_signals`].
#[derive(Clone)]
pub struct PadSignals {
    sender: Sender<Wake>,
    /// Who else hears each change: the window with the keyboard focus, whose key map works
    /// controls by the controllers ([`PadChanges`]).
    listener: Option<PadListener>,
}

/// What hears the controllers connected after each change, on the thread that heard it.
pub type PadListener =
    std::sync::Arc<dyn Fn(&[(GamepadInfo, GamepadState, GamepadDetails)]) + Send + Sync>;

impl PadSignals {
    /// The controllers connected now, after one came, went or changed.
    pub fn pads(&self, pads: Vec<(GamepadInfo, GamepadState, GamepadDetails)>) {
        if let Some(listener) = &self.listener {
            listener(&pads);
        }
        let _ = self.sender.send(Wake::Signal(PadSignal::Pads(pads)));
    }

    /// The same signals, with `listener` told each change too, as it is heard.
    pub fn with_listener(mut self, listener: PadListener) -> PadSignals {
        self.listener = Some(listener);
        self
    }

    /// Whether the controllers reach Android now.
    pub fn active(&self, active: bool) {
        let _ = self.sender.send(Wake::Signal(PadSignal::Active(active)));
    }
}

/// What changed of the controllers from one signal to the next, as a window's key map hears
/// it: each controller whose buttons or sticks changed, and each that went away.
#[derive(Debug, Default)]
pub struct PadChanges {
    last: Vec<crate::key_map::PadInput>,
}

impl PadChanges {
    /// The controllers whose state changed since the last call (`true`: connected), with
    /// each that is gone (`false`).
    pub fn changed(
        &mut self,
        pads: &[(GamepadInfo, GamepadState, GamepadDetails)],
    ) -> Vec<(crate::key_map::PadInput, bool)> {
        let now: Vec<crate::key_map::PadInput> = pads
            .iter()
            .map(|(info, state, _)| {
                crate::key_map::PadInput::of(
                    info.pad_id,
                    state.buttons,
                    (i32::from(state.left_x), i32::from(state.left_y)),
                    (i32::from(state.right_x), i32::from(state.right_y)),
                )
            })
            .collect();
        let mut out = Vec::new();
        for gone in &self.last {
            if !now.iter().any(|pad| pad.pad_id == gone.pad_id) {
                out.push((*gone, false));
            }
        }
        for pad in &now {
            if !self.last.contains(pad) {
                out.push((*pad, true));
            }
        }
        self.last = now;
        out
    }
}

/// What [`follow_events`] waits on.
pub struct PadWaits {
    receiver: Receiver<Wake>,
    sender: Sender<Wake>,
    looks: Option<PadEar>,
}

impl PadWaits {
    /// Tells `ear` ([`PadEar::battery`]) each time the service sends the user's choices, which
    /// it does when the carrier connects and when the Games page opens, so the controllers'
    /// batteries are read again when someone looks at them.
    pub fn tell_looks(mut self, ear: PadEar) -> PadWaits {
        self.looks = Some(ear);
        self
    }
}

/// A way for a platform to tell [`follow_events`] of its controllers, and what it waits on.
pub fn pad_signals() -> (PadSignals, PadWaits) {
    let (sender, receiver) = std::sync::mpsc::channel();
    (
        PadSignals {
            sender: sender.clone(),
            listener: None,
        },
        PadWaits {
            receiver,
            sender,
            looks: None,
        },
    )
}

/// Carries the host's controllers to the user's Android until `stop` is set: every connection,
/// disconnection and change of state, and each rumble effect an app plays back to the
/// controller's motors, for as long as it lasts. The platform tells it of its controllers as
/// they come, go and change ([`pad_signals`], or [`hear`] for a platform that reads them): it
/// waits on
/// what the platform signals and on what the service sends, and wakes on its own only when a
/// rumble ends or a held report to the Games page is due. No controller reaches Android until
/// the platform signals that they do ([`PadSignals::active`]); `rumble` runs a controller's
/// motors. What the service sends is
/// read on a thread of its own while the connection lasts; when the carrying ends (a stop, or
/// a connection that failed) the connection is closed, which ends that thread's wait and tells
/// the service that nothing reads the controllers any more. A lost connection is made again as
/// [`crate::follower::Reconnect`] says: at once after one that ended, and after a try that
/// could not reach the service only once `starts` says it listens. What the platform signals
/// meanwhile is kept, so the latest controllers go out once the service is there.
pub fn follow_events(
    connect: &mut dyn FnMut() -> Box<dyn Connector>,
    starts: &mut dyn crate::follower::ServiceStarts,
    build: &str,
    waits: PadWaits,
    stop: &Stop,
    rumble: &mut dyn FnMut(u32, u16, u16),
    log: &dyn Fn(&str),
) {
    // A stop wakes the wait at once, like any other signal.
    let _stopping = {
        let wake = waits.sender.clone();
        stop.close_on_stop(Closer::new(move || {
            let _ = wake.send(Wake::Stopped);
        }))
    };
    let mut warned = false;
    let mut pads: Vec<(GamepadInfo, GamepadState, GamepadDetails)> = Vec::new();
    let mut active = false;
    let mut connection: u64 = 0;
    let mut reach = crate::follower::Reconnect::new(starts);
    while reach.next(stop) {
        if !take_signals(&waits, &mut pads, &mut active) {
            return;
        }
        connection += 1;
        let mut connector = connect();
        let watch = HostApiClient::connect(&mut *connector, build, CONNECT_TIMEOUT)
            .and_then(|client| client.watch_gamepads());
        let started = watch.and_then(|mut stream| {
            let sender = stream.sender().ok_or_else(|| {
                ClientError::Malformed(
                    "the service connection cannot be written from a second handle".into(),
                )
            })?;
            let closer = stream.closer()?;
            let wake = waits.sender.clone();
            let id = connection;
            std::thread::Builder::new()
                .name("dsa-gamepads-service".into())
                .spawn(move || loop {
                    match stream.wait() {
                        Ok(message) => {
                            if wake.send(Wake::Service(id, message)).is_err() {
                                return;
                            }
                        }
                        Err(why) => {
                            let _ = wake.send(Wake::Ended(id, why.to_string()));
                            return;
                        }
                    }
                })
                .map_err(|why| ClientError::Malformed(format!("no thread to read on: {why}")))?;
            Ok((sender, closer))
        });
        let (mut sender, _closing) = match started {
            Ok((sender, closer)) => (sender, CloseWhenDone(closer)),
            Err(why) => {
                if !warned {
                    log(&format!(
                        "gamepads: cannot give Android the controllers yet: {why}"
                    ));
                    warned = true;
                }
                continue;
            }
        };
        warned = false;
        let mut link = Link::new();
        let mut alive = link.pads(pads.clone(), active, &mut sender, log).is_ok();
        while alive {
            let wake = match link.next_due() {
                Some(due) => match waits
                    .receiver
                    .recv_timeout(due.saturating_duration_since(Instant::now()))
                {
                    Ok(wake) => Some(wake),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match waits.receiver.recv() {
                    Ok(wake) => Some(wake),
                    Err(_) => return,
                },
            };
            let carried = match wake {
                Some(Wake::Signal(PadSignal::Pads(now))) => {
                    pads = now;
                    link.pads(pads.clone(), active, &mut sender, log)
                }
                Some(Wake::Signal(PadSignal::Active(now))) => {
                    active = now;
                    link.carry(active, &mut sender, log)
                }
                Some(Wake::Service(id, message)) if id == connection => {
                    if let (FromService::Choices(_), Some(ear)) = (&message, &waits.looks) {
                        ear.battery();
                    }
                    if link.message(message, rumble, log) {
                        link.carry(active, &mut sender, log)
                    } else {
                        Ok(())
                    }
                }
                Some(Wake::Ended(id, why)) if id == connection => {
                    log(&format!("gamepads: the service connection ended: {why}"));
                    alive = false;
                    Ok(())
                }
                Some(Wake::Stopped) => {
                    link.end(rumble);
                    return;
                }
                // What an earlier connection's reader said.
                Some(Wake::Service(..) | Wake::Ended(..)) => Ok(()),
                // A held report's time came.
                None => link.carry(active, &mut sender, log),
            };
            if let Err(why) = carried {
                log(&format!("gamepads: the service connection ended: {why}"));
                alive = false;
            }
            link.expire(Instant::now(), rumble);
        }
        link.end(rumble);
        reach.ended();
    }
}

/// Closes the service connection of one carrying when it goes out of scope, however the
/// carrying ended: the thread that waits for what the service sends holds the connection, and
/// would otherwise keep it open, and itself waiting, after the carrier is gone.
struct CloseWhenDone(Closer);

impl Drop for CloseWhenDone {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Takes what the platform signalled while no connection carried it, so the latest
/// controllers go out with the next one. False once the owner stopped the carrier.
fn take_signals(
    waits: &PadWaits,
    pads: &mut Vec<(GamepadInfo, GamepadState, GamepadDetails)>,
    active: &mut bool,
) -> bool {
    for wake in waits.receiver.try_iter() {
        match wake {
            Wake::Signal(PadSignal::Pads(now)) => *pads = now,
            Wake::Signal(PadSignal::Active(now)) => *active = now,
            Wake::Stopped => return false,
            // What an earlier connection's reader said.
            Wake::Service(..) | Wake::Ended(..) => {}
        }
    }
    true
}

/// What a platform that reads its controllers hears about them.
enum Heard {
    Arrived,
    Input,
    Battery,
    Stopped,
}

/// Where a platform whose controllers are read ([`GamepadSource`]) tells [`hear`] what it hears
/// about them, from any thread; made by [`pad_ear`].
#[derive(Clone)]
pub struct PadEar {
    sender: Sender<Heard>,
}

impl PadEar {
    /// A controller came or went, or the platform has just begun to listen: the controllers
    /// are read, looking for every one.
    pub fn arrived(&self) {
        let _ = self.sender.send(Heard::Arrived);
    }

    /// A controller sent input that differs from what it sent before: the controllers are read.
    pub fn input(&self) {
        let _ = self.sender.send(Heard::Input);
    }

    /// A controller's battery may have changed, or the user looks at the controllers: they
    /// are read with every battery read again ([`GamepadSource::battery`]).
    pub fn battery(&self) {
        let _ = self.sender.send(Heard::Battery);
    }
}

/// What [`hear`] waits on.
pub struct PadEarWaits {
    receiver: Receiver<Heard>,
    sender: Sender<Heard>,
}

/// A way for a platform to tell [`hear`] what it hears, and what it waits on.
pub fn pad_ear() -> (PadEar, PadEarWaits) {
    let (sender, receiver) = std::sync::mpsc::channel();
    (
        PadEar {
            sender: sender.clone(),
        },
        PadEarWaits { receiver, sender },
    )
}

/// Reads `source` only when the platform hears something of its controllers, until `stop`,
/// and tells `signals` (for [`follow_events`]) each time what it read changed.
///
/// A controller that comes or goes is read when the platform says so ([`PadEar::arrived`]).
/// Where the platform hears each change of a controller's input (`input_heard`), it is read
/// on that word ([`PadEar::input`]), or with every battery read again on the word that a
/// battery may have changed or the user looks ([`PadEar::battery`]) while one is connected,
/// and on nothing else: with no controller connected, or one connected and left alone,
/// nothing is read. Where it cannot, a connected controller is
/// read every [`POLL`] while one is connected (by what was read, or by the platform's own
/// word, [`GamepadSource::connected`]), and nothing is read while none is. Words that come
/// while a read runs make one read after it.
pub fn hear(
    source: &mut dyn GamepadSource,
    waits: PadEarWaits,
    input_heard: bool,
    signals: &PadSignals,
    stop: &Stop,
) {
    // A stop wakes the wait at once.
    let _stopping = {
        let wake = waits.sender.clone();
        stop.close_on_stop(Closer::new(move || {
            let _ = wake.send(Heard::Stopped);
        }))
    };
    let mut told: Option<Vec<(GamepadInfo, GamepadState, GamepadDetails)>> = None;
    let mut polling = false;
    loop {
        let first = if polling {
            match waits.receiver.recv_timeout(POLL) {
                Ok(heard) => Some(heard),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match waits.receiver.recv() {
                Ok(heard) => Some(heard),
                Err(_) => return,
            }
        };
        // A wait that ran out is a poll's turn: a controller is connected.
        let polled = first.is_none();
        let (mut arrived, mut input, mut battery) = (false, false, false);
        for heard in first.into_iter().chain(waits.receiver.try_iter()) {
            match heard {
                Heard::Arrived => arrived = true,
                Heard::Input => input = true,
                Heard::Battery => battery = true,
                Heard::Stopped => return,
            }
        }
        if stop.is_stopped() {
            return;
        }
        if arrived {
            source.arrived();
        }
        if battery {
            source.battery();
        }
        // A word about batteries alone reads nothing while no controller is connected (none
        // read yet, or none in the last read, and the platform does not say one is): there is
        // no battery to read. The carrier passes such a word on each time it connects to the
        // service, before the platform may even have begun to listen.
        if !(polled || arrived || input)
            && !(told.as_ref().is_some_and(|told| !told.is_empty())
                || source.connected() == Some(true))
        {
            continue;
        }
        let read = source_read(source);
        polling = !input_heard && (!read.is_empty() || source.connected() == Some(true));
        if told.as_ref() != Some(&read) {
            signals.pads(read.clone());
            told = Some(read);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(pad_id: u32) -> GamepadInfo {
        GamepadInfo {
            pad_id,
            name: "Xbox Controller".into(),
            vendor_id: 0x045e,
            product_id: 0x028e,
            rumble: true,
        }
    }
    #[derive(Default)]
    struct Sink {
        reports: Vec<Vec<GamepadReport>>,
        events: Vec<GamepadEvent>,
    }

    impl PadSink for Sink {
        fn report(&mut self, inventory: &[GamepadReport]) -> Result<(), ClientError> {
            self.reports.push(inventory.to_vec());
            Ok(())
        }
        fn send(&mut self, event: &GamepadEvent) -> Result<(), ClientError> {
            self.events.push(event.clone());
            Ok(())
        }
    }

    fn heard(pad_id: u32, buttons: u32) -> (GamepadInfo, GamepadState, GamepadDetails) {
        (
            pad(pad_id),
            GamepadState {
                pad_id,
                buttons,
                ..GamepadState::default()
            },
            GamepadDetails::of(&pad(pad_id)),
        )
    }

    #[test]
    fn fr44_a_controller_heard_by_events_reaches_android_and_the_games_page_as_one_read() {
        let mut link = Link::new();
        let mut sink = Sink::default();
        let log = |_: &str| {};
        link.pads(vec![heard(0, buttons::A)], true, &mut sink, &log)
            .unwrap();
        assert_eq!(sink.reports.len(), 1);
        assert_eq!(
            sink.events,
            vec![
                GamepadEvent::Connected(pad(0)),
                GamepadEvent::State(heard(0, buttons::A).1)
            ]
        );
        // A change of state alone is held for the Games page, and due a moment later.
        link.pads(vec![heard(0, buttons::B)], true, &mut sink, &log)
            .unwrap();
        assert_eq!(sink.reports.len(), 1);
        assert!(link.next_due().is_some());
        // Taken away on the Games page: Android hears it go.
        let mut motors = |_: u32, _: u16, _: u16| {};
        assert!(link.message(
            FromService::Choices(vec!["pad:0".into()]),
            &mut motors,
            &log
        ));
        link.carry(true, &mut sink, &log).unwrap();
        assert_eq!(
            sink.events.last(),
            Some(&GamepadEvent::Disconnected { pad_id: 0 })
        );
    }

    #[test]
    fn fr44_a_rumble_from_android_runs_until_its_time_is_over() {
        let mut link = Link::new();
        let mut sink = Sink::default();
        let log = |_: &str| {};
        link.pads(vec![heard(0, 0)], true, &mut sink, &log).unwrap();
        let mut played = Vec::new();
        link.message(
            FromService::Rumble(GamepadRumble {
                pad_id: 0,
                strong: 100,
                weak: 5,
                duration_ms: 50,
            }),
            &mut |pad, strong, weak| played.push((pad, strong, weak)),
            &log,
        );
        assert_eq!(played, vec![(0, 100, 5)]);
        let due = link.next_due().expect("the rumble ends");
        link.expire(due, &mut |pad, strong, weak| {
            played.push((pad, strong, weak))
        });
        assert_eq!(played.last(), Some(&(0, 0, 0)));
        assert_eq!(link.next_due(), None);
    }

    #[test]
    fn fr44_controllers_go_quiet_in_android_while_no_window_of_it_is_in_front() {
        let mut link = Link::new();
        let mut sink = Sink::default();
        let log = |_: &str| {};
        link.pads(vec![heard(0, buttons::A)], false, &mut sink, &log)
            .unwrap();
        assert_eq!(
            sink.events.last(),
            Some(&GamepadEvent::State(GamepadState {
                pad_id: 0,
                ..GamepadState::default()
            }))
        );
        link.carry(true, &mut sink, &log).unwrap();
        assert_eq!(
            sink.events.last(),
            Some(&GamepadEvent::State(heard(0, buttons::A).1))
        );
    }

    #[test]
    fn fr44_a_pad_button_works_its_control_from_the_changes_the_platform_hears() {
        let (signals, _waits) = pad_signals();
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let signals = signals.with_listener({
            let heard = std::sync::Arc::clone(&heard);
            std::sync::Arc::new(
                move |pads: &[(GamepadInfo, GamepadState, GamepadDetails)]| {
                    heard.lock().unwrap().push(pads.len());
                },
            )
        });
        let info = GamepadInfo {
            pad_id: 3,
            name: "pad".into(),
            vendor_id: 0,
            product_id: 0,
            rumble: false,
        };
        let state = GamepadState {
            pad_id: 3,
            buttons: buttons::A,
            ..GamepadState::default()
        };
        let pads = vec![(info, state, GamepadDetails::default())];
        signals.pads(pads.clone());
        assert_eq!(*heard.lock().unwrap(), vec![1]);
        let mut changes = PadChanges::default();
        let first = changes.changed(&pads);
        assert_eq!(first.len(), 1);
        assert!(first[0].1 && first[0].0.buttons == buttons::A);
        assert!(changes.changed(&pads).is_empty(), "nothing changed");
        let gone = changes.changed(&[]);
        assert_eq!(gone.len(), 1);
        assert!(!gone[0].1);
    }
}
