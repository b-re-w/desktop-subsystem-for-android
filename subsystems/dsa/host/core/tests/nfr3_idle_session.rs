//! A running session sleeps until something happens: a request, a message from the guest or
//! one of the lifecycle's deadlines. Nothing wakes it on a timer of its own, a deadline still
//! comes on time, and a guest that ends is heard of at once.

mod common;

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use dsa_host_core::android_api::conformance::Waited;
use dsa_host_core::handshake::ControlHandshake;
use dsa_host_core::session::{
    GuestExit, PrerequisiteChange, Session, SessionConfig, SessionState, StopReason,
};
use dsa_host_core::test_guest::TestGuest;
use dsa_protocol::android;
use dsa_protocol::auth::BootSecret;
use dsa_protocol::control::{envelope::Body, Envelope, GuestBoot, Role};
use dsa_protocol::encode;
use dsa_protocol::handshake::{guest_connect, local_hello};
use dsa_transport::memory::{self, MemoryConnector};
use dsa_transport::{Connection, Connector};

const WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Guest {
    secret: Option<BootSecret>,
    running: bool,
    /// Set when the guest ended by itself.
    ended: Option<String>,
    /// The session's notice for this boot's end.
    notice: Option<GuestExit>,
    /// How many times the session asked whether the guest ended, and what it cannot run
    /// without.
    exit_asks: usize,
    prerequisite_asks: usize,
    /// The session's notice for a change of what the guest needs.
    prerequisite_notice: Option<PrerequisiteChange>,
    /// What the guest cannot run without and is missing, and the time the launcher names for
    /// another question, which passes with it.
    missing: Option<String>,
    again: Option<Instant>,
}

/// A launcher that says when its guest ends, as the kernel's process does, and when what the guest
/// needs may have changed.
#[derive(Clone, Default)]
struct TellingLauncher(Arc<Waited<Guest>>);

impl TellingLauncher {
    /// Says what the guest needs may have changed, as a launcher does when the host's network
    /// changes.
    fn prerequisite_changed(&self) {
        let notice = self.0.lock().prerequisite_notice.clone();
        notice
            .expect("the session asked to hear of a change")
            .changed();
    }

    /// Waits until the session has asked for the prerequisite `asks` times in all.
    fn wait_for_prerequisite_asks(&self, asks: usize) -> bool {
        self.0
            .wait_for(WAIT, |guest| {
                (guest.prerequisite_asks >= asks).then_some(())
            })
            .is_some()
    }

    /// The secret of the boot, once the session has started the guest.
    fn secret(&self) -> BootSecret {
        self.0
            .wait_for(WAIT, |guest| guest.secret.clone())
            .expect("the guest was never started")
    }

    /// Ends the guest as a crash does, and tells the session.
    fn end(&self, why: &str) {
        let notice = {
            let mut guest = self.0.lock();
            guest.ended = Some(why.into());
            guest.notice.clone()
        };
        notice
            .expect("the session asked to hear of the end")
            .ended();
    }

    fn asks(&self) -> (usize, usize) {
        let guest = self.0.lock();
        (guest.exit_asks, guest.prerequisite_asks)
    }
}

impl TestGuest for TellingLauncher {
    fn start(&mut self, secret: &BootSecret) -> Result<(), String> {
        self.0.change(|guest| {
            guest.secret = Some(secret.clone());
            guest.running = true;
            guest.ended = None;
        });
        Ok(())
    }

    fn stop(&mut self, _timeout: Duration) -> Result<(), String> {
        let mut guest = self.0.lock();
        guest.running = false;
        guest.secret = None;
        Ok(())
    }

    fn exited(&mut self) -> Option<String> {
        let mut guest = self.0.lock();
        guest.exit_asks += 1;
        guest.ended.clone()
    }

    fn notify_exit(&mut self, exit: GuestExit) -> bool {
        self.0.lock().notice = Some(exit);
        true
    }

    fn prerequisite(&mut self) -> Option<String> {
        self.0.change(|guest| {
            guest.prerequisite_asks += 1;
            guest.again = guest.again.filter(|again| *again > Instant::now());
        });
        self.0.lock().missing.clone()
    }

    fn prerequisite_again(&self) -> Option<Instant> {
        self.0.lock().again
    }

    fn notify_prerequisite(&mut self, change: PrerequisiteChange) {
        self.0.lock().prerequisite_notice = Some(change);
    }
}

fn session(launcher: TellingLauncher, config: SessionConfig) -> (Session, MemoryConnector) {
    let (listener, connector) = memory::pair();
    let config = SessionConfig {
        connect_timeout: WAIT,
        stop_timeout: WAIT,
        ..config
    };
    (
        Session::new(
            launcher,
            Box::new(listener),
            ControlHandshake::new("dsa-host test", WAIT),
            config,
        ),
        connector,
    )
}

/// Connects as the guest's daemon and says Android is ready.
fn connect_guest(
    connector: &mut MemoryConnector,
    launcher: &TellingLauncher,
) -> Box<dyn Connection> {
    let secret = launcher.secret();
    let mut daemon = connector.connect(WAIT).expect("the daemon connects");
    guest_connect(
        daemon.as_mut(),
        &local_hello(Role::Guest, "dsa-guestd test"),
        &secret,
        WAIT,
    )
    .expect("the host accepts the daemon");
    let mut daemon: Box<dyn Connection> = Box::new(common::PastConnectSettings(daemon));
    daemon
        .send(&encode(&Envelope {
            body: Some(android!(GuestBoot(GuestBoot {
                boot_completed: true,
                agent_connected: true,
            }))),
        }))
        .expect("the daemon sends");
    daemon
}

#[test]
fn nfr3_an_idle_session_wakes_for_nothing_but_its_deadlines() {
    let launcher = TellingLauncher::default();
    let (session, mut connector) = session(launcher.clone(), SessionConfig::default());
    session.start();
    let _daemon = connect_guest(&mut connector, &launcher);
    assert!(session.wait_for(SessionState::Active, WAIT));
    // What the connection brings settles first.
    thread::sleep(Duration::from_millis(300));

    let (exit_asks, prerequisite_asks) = launcher.asks();
    let turns = session.turns();
    let watched = Duration::from_millis(2500);
    thread::sleep(watched);
    let (exit_asks_after, prerequisite_asks_after) = launcher.asks();
    let woke = session.turns() - turns;
    let prerequisite_looks = prerequisite_asks_after - prerequisite_asks;

    assert_eq!(
        exit_asks_after, exit_asks,
        "the session asked whether the guest ended although the launcher tells it"
    );
    // The launcher says when what the guest needs may have changed, so it is not asked on the
    // clock; nothing else wakes the session, where it used to wake fifty times a second and
    // then once a second for the prerequisite.
    assert_eq!(
        prerequisite_looks, 0,
        "the prerequisite was asked for {prerequisite_looks} times in {watched:?} although \
         the launcher tells of its changes"
    );
    assert!(
        woke <= 1,
        "an idle session woke {woke} times in {watched:?}"
    );
}

#[test]
fn nfr3_each_change_the_launcher_tells_of_asks_for_the_prerequisite_once() {
    let launcher = TellingLauncher::default();
    let (session, mut connector) = session(launcher.clone(), SessionConfig::default());
    session.start();
    let _daemon = connect_guest(&mut connector, &launcher);
    assert!(session.wait_for(SessionState::Active, WAIT));
    thread::sleep(Duration::from_millis(300));

    for _ in 0..3 {
        let (_, before) = launcher.asks();
        launcher.prerequisite_changed();
        assert!(
            launcher.wait_for_prerequisite_asks(before + 1),
            "a change the launcher told of was not looked at"
        );
        thread::sleep(Duration::from_millis(300));
        let (_, after) = launcher.asks();
        assert_eq!(
            after,
            before + 1,
            "one change was looked at {} times",
            after - before
        );
    }
}

#[test]
fn nfr3_a_window_manager_that_comes_or_goes_asks_for_the_prerequisite_once() {
    let launcher = TellingLauncher::default();
    let (session, mut connector) = session(launcher.clone(), SessionConfig::default());
    // The user's window manager watches the tasks before Android starts, as it does once the
    // user is signed in.
    session.window_manager_watching(true);
    session.start();
    let _daemon = connect_guest(&mut connector, &launcher);
    assert!(session.wait_for(SessionState::Active, WAIT));
    thread::sleep(Duration::from_millis(300));

    // While it watches, nothing asks.
    let (_, before) = launcher.asks();
    thread::sleep(Duration::from_millis(2500));
    let (_, after) = launcher.asks();
    assert_eq!(
        after, before,
        "the prerequisite was asked for while the window manager watched and nothing changed"
    );

    // Another one comes and goes: each asks once.
    session.window_manager_watching(true);
    assert!(launcher.wait_for_prerequisite_asks(before + 1));
    session.window_manager_watching(false);
    assert!(launcher.wait_for_prerequisite_asks(before + 2));
    thread::sleep(Duration::from_millis(300));
    let (_, after) = launcher.asks();
    assert_eq!(
        after,
        before + 2,
        "two changes of the window managers were looked at {} times",
        after - before
    );
}

#[test]
fn nfr3_what_is_missing_is_asked_for_when_told_and_at_the_one_time_named() {
    let launcher = TellingLauncher::default();
    let (session, mut connector) = session(launcher.clone(), SessionConfig::default());
    session.window_manager_watching(true);
    session.start();
    let _daemon = connect_guest(&mut connector, &launcher);
    assert!(session.wait_for(SessionState::Active, WAIT));
    thread::sleep(Duration::from_millis(300));

    // The window manager goes, and does not come up: it is asked for once then, and once at the
    // time the launcher named.
    let (_, before) = launcher.asks();
    launcher.0.change(|guest| {
        guest.missing = Some("the window manager has gone".into());
        guest.again = Some(Instant::now() + Duration::from_millis(1200));
    });
    session.window_manager_watching(false);
    assert!(launcher.wait_for_prerequisite_asks(before + 2));
    thread::sleep(Duration::from_millis(2500));
    let (_, after) = launcher.asks();
    assert_eq!(after, before + 2, "it was asked for on the clock");

    // The launcher says that it is there again.
    launcher.0.change(|guest| guest.missing = None);
    launcher.prerequisite_changed();
    assert!(launcher.wait_for_prerequisite_asks(before + 3));
}

#[test]
fn nfr3_a_start_that_waits_asks_only_when_told_and_is_stalled_once_the_grace_is_over() {
    let launcher = TellingLauncher::default();
    launcher
        .0
        .change(|guest| guest.missing = Some("no one is signed in".into()));
    let config = SessionConfig {
        prerequisite_grace: Duration::from_millis(1200),
        ..SessionConfig::default()
    };
    let (session, mut connector) = session(launcher.clone(), config);
    session.start();
    assert!(session.wait_for(SessionState::Stalled, WAIT));
    // As it began, and as the grace was over.
    let (_, asks) = launcher.asks();
    assert_eq!(asks, 2);
    thread::sleep(Duration::from_millis(2500));
    assert_eq!(launcher.asks().1, asks, "it was asked for on the clock");

    launcher.0.change(|guest| guest.missing = None);
    launcher.prerequisite_changed();
    let _daemon = connect_guest(&mut connector, &launcher);
    assert!(session.wait_for(SessionState::Active, WAIT));
}

#[test]
fn fr10_the_screen_goes_off_when_the_doze_delay_has_passed() {
    let doze_delay = Duration::from_millis(400);
    let launcher = TellingLauncher::default();
    let (session, mut connector) = session(
        launcher.clone(),
        SessionConfig {
            doze_delay,
            ..SessionConfig::default()
        },
    );
    session.start();
    let mut daemon = connect_guest(&mut connector, &launcher);
    assert!(session.wait_for(SessionState::Active, WAIT));
    // No window has been shown, so the delay counts from the moment Android is ready.
    let hidden = Instant::now();

    let deadline = hidden + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let frame = daemon
            .recv(Some(left))
            .expect("the screen goes off in time");
        let envelope = dsa_protocol::decode(&frame).expect("a control message");
        if let Some(Body::ScreenState(state)) = envelope.body {
            if !state.on {
                break;
            }
        }
    }
    let after = hidden.elapsed();
    assert!(
        after + Duration::from_millis(20) >= doze_delay,
        "the screen went off after {after:?}, before the delay of {doze_delay:?}"
    );
    assert!(
        after < doze_delay + Duration::from_millis(500),
        "the screen went off {after:?} after the windows were hidden, for a delay of \
         {doze_delay:?}"
    );
}

#[test]
fn nfr3_a_guest_that_ends_is_stopped_as_soon_as_the_launcher_says() {
    let launcher = TellingLauncher::default();
    let (session, mut connector) = session(launcher.clone(), SessionConfig::default());
    session.start();
    let _daemon = connect_guest(&mut connector, &launcher);
    assert!(session.wait_for(SessionState::Active, WAIT));
    thread::sleep(Duration::from_millis(200));

    let ended = Instant::now();
    launcher.end("Android's kernel exited by itself");
    assert!(session.wait_for(SessionState::Stopped, WAIT));
    let after = ended.elapsed();
    assert!(
        after < Duration::from_millis(500),
        "the session took {after:?} to hear the guest had ended"
    );
    assert!(matches!(
        session.last_reason(),
        Some(StopReason::GuestExited { .. }) | Some(StopReason::GuestCrashed { .. })
    ));
}
