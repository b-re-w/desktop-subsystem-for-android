//! When the service starts a user's window manager, against a fake of the platform.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dsa_host_core::window_manager::{
    Changed, Kept, NotStarted, WindowManagerHost, WindowManagerKeeper,
};
use dsa_host_core::IDENTITY;

#[derive(Default)]
struct Fake {
    running: bool,
    starts: u32,
    cannot_start: Option<String>,
    nobody_signed_in: bool,
    comes_up: bool,
    changed: Option<Changed>,
}

#[derive(Clone, Default)]
struct Host(Arc<Mutex<Fake>>);

impl WindowManagerHost for Host {
    fn running(&mut self) -> bool {
        self.0.lock().unwrap().running
    }
    fn tell(&mut self, changed: Changed) {
        self.0.lock().unwrap().changed = Some(changed);
    }
    fn start(&mut self) -> Result<(), NotStarted> {
        let mut fake = self.0.lock().unwrap();
        if fake.nobody_signed_in {
            return Err(NotStarted::NobodySignedIn("nobody is signed in".into()));
        }
        if let Some(why) = fake.cannot_start.clone() {
            return Err(NotStarted::Failed(why));
        }
        fake.starts += 1;
        fake.running = fake.comes_up;
        Ok(())
    }
}

fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

#[test]
fn fr3_a_running_window_manager_is_left_alone() {
    let host = Host::default();
    host.0.lock().unwrap().running = true;
    let mut keeper = WindowManagerKeeper::new(host.clone(), IDENTITY);
    assert_eq!(keeper.check(Instant::now()), None);
    assert_eq!(host.0.lock().unwrap().starts, 0);
}

#[test]
fn fr3_a_window_manager_that_is_not_running_is_started_once_and_given_time() {
    let host = Host::default();
    let mut keeper = WindowManagerKeeper::new(host.clone(), IDENTITY);
    let now = Instant::now();
    let said = keeper.check(now).expect("Android has to wait for it");
    assert!(said.contains("starting"), "{said}");
    assert!(keeper.check(now + seconds(1)).is_some());
    assert_eq!(host.0.lock().unwrap().starts, 1);

    host.0.lock().unwrap().running = true;
    assert_eq!(keeper.check(now + seconds(2)), None);
}

#[test]
fn fr3_a_window_manager_that_dies_while_android_runs_is_started_again() {
    let host = Host::default();
    host.0.lock().unwrap().comes_up = true;
    let mut keeper = WindowManagerKeeper::new(host.clone(), IDENTITY);
    let now = Instant::now();
    assert!(keeper.check(now).is_some());
    assert_eq!(keeper.check(now + seconds(1)), None);

    host.0.lock().unwrap().running = false;
    assert!(keeper.check(now + seconds(2)).is_some());
    assert_eq!(host.0.lock().unwrap().starts, 2);
    assert_eq!(keeper.check(now + seconds(3)), None);
}

#[test]
fn fr3_a_window_manager_that_keeps_exiting_is_retried_more_slowly_and_reported() {
    let host = Host::default();
    let mut keeper = WindowManagerKeeper::new(host.clone(), IDENTITY);
    let begin = Instant::now();
    let mut said = String::new();
    for second in 0..600 {
        if let Some(why) = keeper.check(begin + seconds(second)) {
            said = why;
        }
    }
    let starts = host.0.lock().unwrap().starts;
    assert!((5..=15).contains(&starts), "{starts} starts in ten minutes");
    assert!(said.contains("keeps exiting"), "{said}");
}

#[test]
fn fr3_a_window_manager_that_cannot_be_started_says_why_and_is_tried_again() {
    let host = Host::default();
    host.0.lock().unwrap().cannot_start = Some("no one is signed in".into());
    let mut keeper = WindowManagerKeeper::new(host.clone(), IDENTITY);
    let now = Instant::now();
    let said = keeper.check(now).expect("Android has to wait for it");
    assert!(said.contains("no one is signed in"), "{said}");

    host.0.lock().unwrap().cannot_start = None;
    assert!(keeper.check(now + seconds(1)).is_some());
    assert_eq!(host.0.lock().unwrap().starts, 0, "not yet");
    assert!(keeper.check(now + seconds(6)).is_some());
    assert_eq!(host.0.lock().unwrap().starts, 1);
}

#[test]
fn nfr12_what_the_keeper_says_names_dsa_and_android_word_for_word() {
    let host = Host::default();
    let mut keeper = WindowManagerKeeper::new(host.clone(), IDENTITY);
    let begin = Instant::now();
    assert_eq!(
        keeper.check(begin).as_deref(),
        Some("the DSA Window Manager is starting; Android needs its renderer")
    );
    let mut said = String::new();
    for second in 0..600 {
        if let Some(why) = keeper.check(begin + seconds(second)) {
            said = why;
        }
    }
    let starts = host.0.lock().unwrap().starts;
    assert_eq!(
        said,
        format!(
            "the DSA Window Manager keeps exiting (started {starts} times), and Android cannot \
             boot without its renderer. Its log says why"
        )
    );

    let host = Host::default();
    host.0.lock().unwrap().cannot_start = Some("no one is signed in".into());
    let mut keeper = WindowManagerKeeper::new(host, IDENTITY);
    assert_eq!(
        keeper.check(begin).as_deref(),
        Some(
            "the DSA Window Manager is not running and cannot be started, and Android cannot \
             boot without its renderer: no one is signed in"
        )
    );
}

#[test]
fn nfr3_the_window_manager_is_looked_at_again_only_when_it_may_have_changed() {
    let host = Host::default();
    host.0.lock().unwrap().comes_up = true;
    let mut keeper = WindowManagerKeeper::new(host.clone(), IDENTITY);
    keeper.tell(Arc::new(|| {}));
    assert!(host.0.lock().unwrap().changed.is_some());

    // One that was started has until one time to come up.
    let now = Instant::now();
    assert!(keeper.check(now).is_some());
    assert_eq!(keeper.again(), Some(now + seconds(10)));
    // One that runs is left alone until the platform says that it ended.
    assert_eq!(keeper.check(now + seconds(1)), None);
    assert_eq!(keeper.again(), None);

    // Nobody can say when to try again but whoever hears the user sign in.
    let mut fake = host.0.lock().unwrap();
    (fake.running, fake.nobody_signed_in) = (false, true);
    drop(fake);
    let said = keeper.check(now + seconds(2)).unwrap();
    assert!(said.contains("nobody is signed in"), "{said}");
    assert_eq!(keeper.again(), None);
    host.0.lock().unwrap().nobody_signed_in = false;
    assert!(keeper.check(now + seconds(3)).is_some());
    assert_eq!(keeper.check(now + seconds(4)), None);
}

#[test]
fn fr3_a_window_manager_that_served_long_and_ended_is_no_one_that_keeps_exiting() {
    let host = Host::default();
    host.0.lock().unwrap().comes_up = true;
    let mut keeper = WindowManagerKeeper::new(host.clone(), IDENTITY);
    let mut now = Instant::now();
    for _ in 0..6 {
        let said = keeper.check(now).unwrap();
        assert!(said.contains("is starting"), "{said}");
        // Nobody looks at it while it serves: only its end is told.
        assert_eq!(keeper.check(now + seconds(1)), None);
        now += seconds(90);
        host.0.lock().unwrap().running = false;
    }
}
