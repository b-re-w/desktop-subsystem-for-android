//! The lifecycle of a guest's session, driven by what a guest says and the host does, with no
//! guest's messages: each step is told its time, so the waits are counted without sleeping.

use std::time::{Duration, Instant};

use dsx_process::session::{
    Act, BootCheck, GuestStall, Lifecycle, Overdue, SessionState, Slept, Timing,
};

const TIMING: Timing = Timing {
    ready_timeout: Duration::from_secs(300),
    agent_timeout: Duration::from_secs(60),
    prerequisite_grace: Duration::from_secs(30),
    prerequisite_stop_after: Duration::from_secs(120),
    doze_delay: Duration::from_secs(30),
    freeze_after: None,
};

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

/// A lifecycle whose guest was launched at `t0` and has not said anything yet.
fn started(t0: Instant) -> Lifecycle {
    let mut lifecycle = Lifecycle::new(t0);
    lifecycle.starting();
    lifecycle.launched(t0);
    lifecycle.daemon_connected(t0);
    lifecycle.take_acts();
    lifecycle
}

/// A lifecycle whose guest booted with its agent at `t0` and is `Active`.
fn active(t0: Instant) -> Lifecycle {
    let mut lifecycle = started(t0);
    assert!(lifecycle.boot_finished(t0));
    assert!(lifecycle.agent(true, t0));
    assert_eq!(lifecycle.check_boot(t0, &TIMING), BootCheck::Ready);
    assert_eq!(lifecycle.state(), SessionState::Active);
    lifecycle.take_acts();
    lifecycle
}

/// A lifecycle that went into Doze at `t0 + 40 s`: no window shown, the screen off after the
/// doze delay, and the guest in deep idle.
fn dozing(t0: Instant, timing: &Timing) -> Lifecycle {
    let mut lifecycle = active(t0);
    assert!(!lifecycle.tick(t0 + secs(30), timing));
    lifecycle.guest_idle(true, t0 + secs(40));
    assert_eq!(lifecycle.state(), SessionState::Dozing);
    lifecycle.take_acts();
    lifecycle
}

#[test]
fn fr2_a_new_lifecycle_is_stopped_with_its_screen_taken_to_be_on() {
    let lifecycle = Lifecycle::new(Instant::now());
    assert_eq!(lifecycle.state(), SessionState::Stopped);
    assert!(!lifecycle.running());
    assert!(lifecycle.screen_on());
    assert!(!lifecycle.shown());
    assert!(!lifecycle.agent_connected());
}

#[test]
fn fr2_the_running_states_are_those_from_the_start_until_the_stop() {
    use SessionState::*;
    for state in [Starting, Stalled, Active, Dozing, Frozen] {
        assert!(state.running(), "{state}");
    }
    for state in [Stopped, Stopping] {
        assert!(!state.running(), "{state}");
    }
}

#[test]
fn fr2_a_start_stays_starting_until_the_guest_has_booted_and_its_agent_is_there() {
    let t0 = Instant::now();
    let mut lifecycle = Lifecycle::new(t0);
    lifecycle.starting();
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Starting)]);
    lifecycle.launched(t0);
    lifecycle.daemon_connected(t0);
    assert_eq!(lifecycle.check_boot(t0, &TIMING), BootCheck::Unchanged);
    assert!(lifecycle.boot_finished(t0 + secs(5)));
    assert!(
        !lifecycle.boot_finished(t0 + secs(6)),
        "said once per start"
    );
    assert_eq!(
        lifecycle.check_boot(t0 + secs(6), &TIMING),
        BootCheck::Unchanged
    );
    assert_eq!(lifecycle.state(), SessionState::Starting);
    assert!(lifecycle.agent(true, t0 + secs(7)));
    assert!(
        !lifecycle.agent(true, t0 + secs(8)),
        "the same word changes nothing"
    );
    assert_eq!(
        lifecycle.check_boot(t0 + secs(8), &TIMING),
        BootCheck::Ready
    );
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Active)]);
}

#[test]
fn fr2_a_guest_that_does_not_finish_booting_in_time_stalls_and_recovers() {
    let t0 = Instant::now();
    let mut lifecycle = started(t0);
    assert_eq!(lifecycle.overdue(t0 + secs(299), &TIMING), None);
    assert_eq!(
        lifecycle.check_boot(t0 + secs(300), &TIMING),
        BootCheck::Overdue(Overdue::Late {
            stall: GuestStall::BootUnfinished,
            waited: secs(300),
        })
    );
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Stalled)]);
    // A stall that goes on is not entered again, though the time it counts grows.
    assert_eq!(
        lifecycle.check_boot(t0 + secs(310), &TIMING),
        BootCheck::Overdue(Overdue::Late {
            stall: GuestStall::BootUnfinished,
            waited: secs(310),
        })
    );
    assert_eq!(lifecycle.take_acts(), []);
    // The boot finishes, and the agent comes later: the stall's cause is gone first.
    lifecycle.boot_finished(t0 + secs(320));
    assert_eq!(
        lifecycle.check_boot(t0 + secs(320), &TIMING),
        BootCheck::Recovered
    );
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Starting)]);
    lifecycle.agent(true, t0 + secs(321));
    assert_eq!(
        lifecycle.check_boot(t0 + secs(321), &TIMING),
        BootCheck::Ready
    );
    assert_eq!(lifecycle.state(), SessionState::Active);
}

#[test]
fn fr2_an_agent_that_goes_and_does_not_come_back_stalls_a_running_session() {
    let t0 = Instant::now();
    let mut lifecycle = active(t0);
    assert!(lifecycle.agent(false, t0 + secs(10)));
    assert_eq!(
        lifecycle.check_boot(t0 + secs(69), &TIMING),
        BootCheck::Unchanged
    );
    assert_eq!(
        lifecycle.check_boot(t0 + secs(70), &TIMING),
        BootCheck::Overdue(Overdue::Late {
            stall: GuestStall::AgentUnreachable,
            waited: secs(60),
        })
    );
    assert_eq!(lifecycle.state(), SessionState::Stalled);
    lifecycle.agent(true, t0 + secs(80));
    assert_eq!(
        lifecycle.check_boot(t0 + secs(80), &TIMING),
        BootCheck::Ready
    );
    assert_eq!(lifecycle.state(), SessionState::Active);
}

#[test]
fn fr2_a_missing_prerequisite_stalls_after_its_grace_and_stops_the_guest_later() {
    let t0 = Instant::now();
    let mut lifecycle = active(t0);
    lifecycle.prerequisite(Some("the network is gone".into()), t0 + secs(10));
    // Asked again, the wait still counts from when it went missing.
    lifecycle.prerequisite(Some("the network is still gone".into()), t0 + secs(20));
    assert!(lifecycle.prerequisite_missing());
    assert_eq!(
        lifecycle.check_boot(t0 + secs(39), &TIMING),
        BootCheck::Unchanged
    );
    assert_eq!(
        lifecycle.check_boot(t0 + secs(40), &TIMING),
        BootCheck::Overdue(Overdue::Prerequisite("the network is still gone".into()))
    );
    assert_eq!(lifecycle.state(), SessionState::Stalled);
    assert_eq!(
        lifecycle.check_boot(t0 + secs(130), &TIMING),
        BootCheck::Lost("the network is still gone".into())
    );
    // Back in time, it is a stall that ends.
    let mut lifecycle = active(t0);
    lifecycle.prerequisite(Some("gone".into()), t0 + secs(10));
    lifecycle.check_boot(t0 + secs(40), &TIMING);
    lifecycle.prerequisite(None, t0 + secs(50));
    assert_eq!(
        lifecycle.check_boot(t0 + secs(50), &TIMING),
        BootCheck::Ready
    );
}

#[test]
fn fr2_a_start_that_waits_for_its_prerequisite_stalls_after_the_grace_and_goes_on_when_it_comes() {
    let t0 = Instant::now();
    let mut lifecycle = Lifecycle::new(t0);
    lifecycle.starting();
    lifecycle.take_acts();
    lifecycle.prerequisite_awaited(secs(29), &TIMING);
    assert_eq!(lifecycle.state(), SessionState::Starting);
    lifecycle.prerequisite_awaited(secs(30), &TIMING);
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Stalled)]);
    lifecycle.prerequisite_awaited(secs(31), &TIMING);
    assert_eq!(lifecycle.take_acts(), [], "a stall is entered once");
    lifecycle.prerequisite_ready();
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Starting)]);
    lifecycle.prerequisite_ready();
    assert_eq!(lifecycle.take_acts(), []);
}

#[test]
fn fr10_with_every_window_hidden_the_screen_goes_off_and_deep_idle_dozes() {
    let t0 = Instant::now();
    let mut lifecycle = active(t0);
    assert!(!lifecycle.tick(t0 + secs(29), &TIMING));
    assert_eq!(lifecycle.take_acts(), []);
    assert!(!lifecycle.tick(t0 + secs(30), &TIMING));
    assert_eq!(lifecycle.take_acts(), [Act::Screen(false)]);
    assert!(!lifecycle.screen_on());
    // Said once.
    lifecycle.tick(t0 + secs(31), &TIMING);
    assert_eq!(lifecycle.take_acts(), []);
    assert_eq!(lifecycle.state(), SessionState::Active);
    // The state first, then the word on deep idle.
    lifecycle.guest_idle(true, t0 + secs(40));
    assert_eq!(
        lifecycle.take_acts(),
        [Act::State(SessionState::Dozing), Act::DeepIdle(true)]
    );
}

#[test]
fn fr10_a_shown_window_keeps_the_screen_on_and_deep_idle_with_the_screen_on_is_not_doze() {
    let t0 = Instant::now();
    let mut lifecycle = active(t0);
    assert!(lifecycle.windows_shown(true, t0), "a running guest wakes");
    lifecycle.wake();
    assert_eq!(lifecycle.take_acts(), [], "its screen was on already");
    assert!(!lifecycle.tick(t0 + secs(3600), &TIMING));
    assert_eq!(lifecycle.take_acts(), []);
    lifecycle.guest_idle(true, t0 + secs(3600));
    assert_eq!(lifecycle.take_acts(), [Act::DeepIdle(true)]);
    assert_eq!(lifecycle.state(), SessionState::Active);
    // Hidden again, the doze delay counts from then.
    assert!(!lifecycle.windows_shown(false, t0 + secs(3600)));
    assert!(!lifecycle.tick(t0 + secs(3629), &TIMING));
    assert_eq!(lifecycle.take_acts(), []);
    lifecycle.tick(t0 + secs(3630), &TIMING);
    assert_eq!(lifecycle.take_acts(), [Act::Screen(false)]);
}

#[test]
fn fr10_showing_a_window_while_dozing_makes_the_session_active_at_once() {
    let t0 = Instant::now();
    let mut lifecycle = dozing(t0, &TIMING);
    assert!(lifecycle.windows_shown(true, t0 + secs(50)));
    lifecycle.wake();
    assert_eq!(
        lifecycle.take_acts(),
        [
            Act::DeepIdle(false),
            Act::Screen(true),
            Act::State(SessionState::Active),
        ]
    );
    // The word on windows is kept while no guest runs, and wakes nothing.
    let mut stopped = Lifecycle::new(t0);
    assert!(!stopped.windows_shown(true, t0));
    assert!(stopped.shown());
}

#[test]
fn fr10_the_guest_leaving_deep_idle_for_maintenance_keeps_the_session_dozing() {
    let t0 = Instant::now();
    let mut lifecycle = dozing(t0, &TIMING);
    lifecycle.guest_idle(false, t0 + secs(100));
    assert_eq!(lifecycle.take_acts(), [Act::DeepIdle(false)]);
    assert_eq!(lifecycle.state(), SessionState::Dozing);
    lifecycle.guest_idle(true, t0 + secs(110));
    assert_eq!(lifecycle.take_acts(), [Act::DeepIdle(true)]);
    assert_eq!(lifecycle.state(), SessionState::Dozing);
}

#[test]
fn fr10_a_dozing_guest_is_never_frozen_by_default() {
    let t0 = Instant::now();
    let mut lifecycle = dozing(t0, &TIMING);
    assert!(!lifecycle.tick(t0 + secs(365 * 24 * 3600), &TIMING));
    assert_eq!(lifecycle.next_deadline(t0 + secs(40), &TIMING), None);
}

#[test]
fn fr10_with_freezing_chosen_a_dozing_guest_is_frozen_and_a_shown_window_thaws_it() {
    let t0 = Instant::now();
    let timing = Timing {
        freeze_after: Some(secs(60)),
        ..TIMING
    };
    let mut lifecycle = dozing(t0, &timing);
    assert_eq!(
        lifecycle.next_deadline(t0 + secs(40), &timing),
        Some(t0 + secs(100))
    );
    assert!(!lifecycle.tick(t0 + secs(99), &timing));
    assert!(lifecycle.tick(t0 + secs(100), &timing));
    assert_eq!(lifecycle.freezing(), Ok(true));
    assert_eq!(lifecycle.take_acts(), [], "the screen is off already");
    lifecycle.frozen(t0 + secs(100));
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Frozen)]);
    assert_eq!(lifecycle.freezing(), Ok(false), "frozen already");
    // Nothing of the boot is looked at while frozen.
    assert_eq!(
        lifecycle.check_boot(t0 + secs(10_000), &timing),
        BootCheck::Unchanged
    );
    assert!(lifecycle.windows_shown(true, t0 + secs(200)));
    lifecycle.thawed(t0 + secs(200));
    lifecycle.wake();
    assert_eq!(
        lifecycle.take_acts(),
        [
            Act::DeepIdle(false),
            Act::Screen(true),
            Act::State(SessionState::Active),
        ]
    );
}

#[test]
fn fr10_a_freeze_the_user_asks_for_turns_the_screen_off_first() {
    let t0 = Instant::now();
    let mut lifecycle = active(t0);
    assert_eq!(lifecycle.freezing(), Ok(true));
    assert_eq!(lifecycle.take_acts(), [Act::Screen(false)]);
    lifecycle.frozen(t0 + secs(1));
    assert_eq!(lifecycle.state(), SessionState::Frozen);
}

#[test]
fn fr10_freezing_needs_a_guest_that_is_up() {
    let t0 = Instant::now();
    let mut lifecycle = Lifecycle::new(t0);
    assert_eq!(lifecycle.freezing(), Err(SessionState::Stopped));
    let mut lifecycle = started(t0);
    assert_eq!(lifecycle.freezing(), Err(SessionState::Starting));
    assert_eq!(lifecycle.take_acts(), []);
}

#[test]
fn fr10_a_freeze_that_fails_is_tried_once_per_stay_in_doze() {
    let t0 = Instant::now();
    let timing = Timing {
        freeze_after: Some(secs(60)),
        ..TIMING
    };
    let mut lifecycle = dozing(t0, &timing);
    assert!(lifecycle.tick(t0 + secs(100), &timing));
    lifecycle.freeze_failed();
    assert!(!lifecycle.tick(t0 + secs(1000), &timing));
    assert_eq!(lifecycle.state(), SessionState::Dozing);
}

#[test]
fn fr10_a_guest_thawed_for_work_stays_dozing_and_its_freeze_timer_starts_again() {
    let t0 = Instant::now();
    let timing = Timing {
        freeze_after: Some(secs(60)),
        ..TIMING
    };
    let mut lifecycle = dozing(t0, &timing);
    lifecycle.tick(t0 + secs(100), &timing);
    lifecycle.freezing().unwrap();
    lifecycle.frozen(t0 + secs(100));
    lifecycle.take_acts();
    lifecycle.thawed(t0 + secs(500));
    lifecycle.back_to_doze(t0 + secs(500));
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Dozing)]);
    assert!(!lifecycle.screen_on());
    assert!(!lifecycle.tick(t0 + secs(559), &timing));
    assert!(lifecycle.tick(t0 + secs(560), &timing));
}

#[test]
fn fr10_a_freeze_does_not_age_the_wait_for_an_agent_that_has_gone() {
    let t0 = Instant::now();
    let mut lifecycle = active(t0);
    lifecycle.agent(false, t0 + secs(10));
    lifecycle.freezing().unwrap();
    lifecycle.frozen(t0 + secs(20));
    // Frozen for an hour: of the agent's 60 s, 10 had gone before.
    lifecycle.thawed(t0 + secs(3620));
    lifecycle.wake();
    lifecycle.take_acts();
    assert_eq!(
        lifecycle.check_boot(t0 + secs(3669), &TIMING),
        BootCheck::Unchanged
    );
    assert!(matches!(
        lifecycle.check_boot(t0 + secs(3670), &TIMING),
        BootCheck::Overdue(Overdue::Late {
            stall: GuestStall::AgentUnreachable,
            ..
        })
    ));
}

#[test]
fn fr10_a_stall_during_doze_returns_to_dozing_with_the_time_its_freeze_timer_had() {
    let t0 = Instant::now();
    let timing = Timing {
        freeze_after: Some(secs(600)),
        ..TIMING
    };
    // Dozing since 40 s, its prerequisite gone at 100 s: stalled at 130 s, with 90 s counted.
    let mut lifecycle = dozing(t0, &timing);
    lifecycle.prerequisite(Some("gone".into()), t0 + secs(100));
    assert!(matches!(
        lifecycle.check_boot(t0 + secs(130), &timing),
        BootCheck::Overdue(Overdue::Prerequisite(_))
    ));
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Stalled)]);
    // It comes back at 1000 s, and the guest has dozed all along: the time stalled does not
    // count, so the freeze comes 510 s later.
    lifecycle.prerequisite(None, t0 + secs(1000));
    assert_eq!(
        lifecycle.check_boot(t0 + secs(1000), &timing),
        BootCheck::Ready
    );
    assert_eq!(lifecycle.take_acts(), [Act::State(SessionState::Dozing)]);
    assert!(!lifecycle.tick(t0 + secs(1509), &timing));
    assert!(lifecycle.tick(t0 + secs(1510), &timing));
}

#[test]
fn fr10_a_window_shown_during_a_stall_ends_the_doze_it_interrupted() {
    let t0 = Instant::now();
    let mut lifecycle = dozing(t0, &TIMING);
    lifecycle.prerequisite(Some("gone".into()), t0 + secs(100));
    lifecycle.check_boot(t0 + secs(130), &TIMING);
    lifecycle.take_acts();
    assert!(lifecycle.windows_shown(true, t0 + secs(170)));
    lifecycle.wake();
    assert_eq!(
        lifecycle.take_acts(),
        [Act::DeepIdle(false), Act::Screen(true)]
    );
    assert_eq!(lifecycle.state(), SessionState::Stalled);
    lifecycle.prerequisite(None, t0 + secs(180));
    assert_eq!(
        lifecycle.check_boot(t0 + secs(180), &TIMING),
        BootCheck::Ready
    );
    assert_eq!(lifecycle.state(), SessionState::Active);
}

#[test]
fn fr10_the_hosts_sleep_turns_the_screen_off_and_its_wake_brings_it_back_without_counting_the_sleep(
) {
    let t0 = Instant::now();
    let mut lifecycle = active(t0);
    lifecycle.windows_shown(true, t0);
    lifecycle.take_acts();
    assert!(lifecycle.host_sleeping(t0 + secs(10)));
    assert_eq!(lifecycle.take_acts(), [Act::Screen(false)]);
    assert!(lifecycle.host_asleep());
    // Nothing moves on while the host sleeps.
    lifecycle.windows_shown(false, t0 + secs(11));
    assert!(!lifecycle.tick(t0 + secs(1000), &TIMING));
    assert_eq!(lifecycle.next_deadline(t0 + secs(11), &TIMING), None);
    assert_eq!(
        lifecycle.host_woke(t0 + secs(3610)),
        Some(Slept {
            slept: secs(3600),
            wake: true,
        })
    );
    lifecycle.wake();
    assert_eq!(lifecycle.take_acts(), [Act::Screen(true)]);
    // The window was hidden 1 s after the sleep began: the doze delay has 29 s left.
    assert_eq!(
        lifecycle.next_deadline(t0 + secs(3610), &TIMING),
        Some(t0 + secs(3641))
    );
    assert_eq!(lifecycle.host_woke(t0 + secs(3700)), None, "woke once");
}

#[test]
fn fr10_a_dozing_guest_stays_dozing_when_the_host_wakes() {
    let t0 = Instant::now();
    let mut lifecycle = dozing(t0, &TIMING);
    assert!(lifecycle.host_sleeping(t0 + secs(50)));
    assert_eq!(lifecycle.take_acts(), [], "its screen was off");
    let slept = lifecycle.host_woke(t0 + secs(150)).unwrap();
    assert!(!slept.wake);
    assert_eq!(lifecycle.state(), SessionState::Dozing);
}

#[test]
fn fr10_a_stopped_or_frozen_guest_is_not_asked_before_the_host_sleeps() {
    let t0 = Instant::now();
    let mut lifecycle = Lifecycle::new(t0);
    assert!(!lifecycle.host_sleeping(t0));
    lifecycle.forget_sleep();
    assert!(!lifecycle.host_asleep());
    let mut lifecycle = active(t0);
    lifecycle.freezing().unwrap();
    lifecycle.frozen(t0);
    lifecycle.take_acts();
    assert!(!lifecycle.host_sleeping(t0 + secs(1)));
    let mut lifecycle = started(t0);
    assert!(
        lifecycle.host_sleeping(t0 + secs(1)),
        "a starting guest writes too"
    );
    assert_eq!(lifecycle.take_acts(), []);
}

#[test]
fn fr10_the_lifecycle_wakes_only_at_its_next_deadline() {
    let t0 = Instant::now();
    let mut lifecycle = started(t0);
    // Booting: the ready timeout.
    assert_eq!(lifecycle.next_deadline(t0, &TIMING), Some(t0 + secs(300)));
    // A deadline acted on at the last look is not woken for again.
    assert_eq!(lifecycle.next_deadline(t0 + secs(300), &TIMING), None);
    lifecycle.boot_finished(t0 + secs(10));
    // Booted without its agent: the agent timeout.
    assert_eq!(
        lifecycle.next_deadline(t0 + secs(10), &TIMING),
        Some(t0 + secs(70))
    );
    lifecycle.agent(true, t0 + secs(20));
    lifecycle.check_boot(t0 + secs(20), &TIMING);
    // Active with no window shown: the doze delay, from when it became ready.
    assert_eq!(
        lifecycle.next_deadline(t0 + secs(20), &TIMING),
        Some(t0 + secs(50))
    );
    lifecycle.prerequisite(Some("gone".into()), t0 + secs(25));
    assert_eq!(
        lifecycle.next_deadline(t0 + secs(25), &TIMING),
        Some(t0 + secs(50))
    );
    lifecycle.windows_shown(true, t0 + secs(26));
    // With a window shown: the prerequisite's grace.
    assert_eq!(
        lifecycle.next_deadline(t0 + secs(26), &TIMING),
        Some(t0 + secs(55))
    );
}

#[test]
fn fr2_a_stop_is_stopping_then_stopped_and_a_failed_stop_says_stopping_again() {
    let t0 = Instant::now();
    let mut lifecycle = active(t0);
    lifecycle.stopping();
    lifecycle.stopping();
    lifecycle.stopped();
    assert_eq!(
        lifecycle.take_acts(),
        [
            Act::State(SessionState::Stopping),
            Act::State(SessionState::Stopping),
            Act::State(SessionState::Stopped),
        ]
    );
    assert!(!lifecycle.running());
}

#[test]
fn fr2_a_new_start_forgets_the_last_boot_and_its_agent() {
    let t0 = Instant::now();
    let mut lifecycle = dozing(t0, &TIMING);
    lifecycle.stopping();
    lifecycle.stopped();
    lifecycle.take_acts();
    lifecycle.starting();
    assert_eq!(
        lifecycle.take_acts(),
        [Act::State(SessionState::Starting), Act::DeepIdle(false)]
    );
    assert!(!lifecycle.booted());
    assert!(!lifecycle.agent_connected());
    lifecycle.launched(t0 + secs(1000));
    assert_eq!(lifecycle.started_at(), t0 + secs(1000));
}
