//! Windows 11's touch gestures, turned off while a task window is in front (the shared
//! core's), with DSA's service behind them and the user's value kept in their DSA folder.

use std::time::{Duration, Instant};

pub use dsx_window::compositor::touch_gestures::*;

use dsa_host_core::host_api::HostApiClient;
use dsa_host_core::touch_gestures::TouchGesturesState;
use dsa_transport::Connector;

/// The build the window manager names itself by when it reports the gestures.
const BUILD: &str = "dsa-wm touch gestures";

/// How long a call to the service may take.
const ANSWER: Duration = Duration::from_secs(2);

/// How often the window manager tries the service again while it cannot reach it.
const RETRY: Duration = Duration::from_secs(5);

/// [`TouchGestureSetup::system`] with the value kept in the user's DSA folder. `None` when this
/// process cannot tell where that is.
pub fn for_this_user() -> Option<TouchGestureSetup> {
    crate::paths::UserRoot::current()
        .map(|root| TouchGestureSetup::system(root.dir().join("touch-gestures-original.txt")))
}

/// The user's setting and the window manager's report, through DSA's local API.
pub struct ServiceGestures {
    connector: Box<dyn Connector>,
    client: Option<HostApiClient>,
    /// The last state the service was told, on this connection.
    told: Option<TouchGesturesState>,
    last_try: Option<Instant>,
    /// The user's setting as last read; on until the service says otherwise.
    wanted: bool,
}

impl ServiceGestures {
    /// Reaches the service through `connector`, on the first call.
    pub fn new(connector: Box<dyn Connector>) -> ServiceGestures {
        ServiceGestures {
            connector,
            client: None,
            told: None,
            last_try: None,
            wanted: true,
        }
    }

    fn connected(&mut self) -> Option<&mut HostApiClient> {
        if self.client.is_none() {
            if self.last_try.is_some_and(|at| at.elapsed() < RETRY) {
                return None;
            }
            self.last_try = Some(Instant::now());
            self.client = HostApiClient::connect(&mut *self.connector, BUILD, ANSWER).ok();
            self.told = None;
        }
        self.client.as_mut()
    }
}

impl GestureService for ServiceGestures {
    fn refresh(&mut self) -> bool {
        if let Some(client) = self.connected() {
            match client.settings(&dsa_host_core::android_api::SETTINGS_WIRE) {
                Ok(report) => self.wanted = report.settings.touch_gestures_off,
                Err(_) => self.client = None,
            }
        }
        self.wanted
    }

    /// Tells the service `state` unless it has it already.
    fn tell(&mut self, state: &TouchGesturesState) {
        if self.client.is_some() && self.told.as_ref() == Some(state) {
            return;
        }
        let Some(client) = self.connected() else {
            return;
        };
        match client.report_touch_gestures(state) {
            Ok(()) => self.told = Some(state.clone()),
            Err(_) => self.client = None,
        }
    }

    /// Once the wait after the last try to reach the service has passed.
    fn retry_at(&self, state: &TouchGesturesState) -> Option<Instant> {
        if self.client.is_some() && self.told.as_ref() == Some(state) {
            return None;
        }
        Some(self.last_try.map_or_else(Instant::now, |at| at + RETRY))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::android_api::conformance::FakeAndroid;
    use dsa_host_core::android_api::AndroidService;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::thread;

    use dsa_host_core::android_api::conformance::{FakeAndroids, RunningService};
    use dsa_host_core::host_api::HostApiService;
    use dsa_host_core::settings::{MemorySettings, Settings, SettingsStore};
    use dsa_transport::local;

    /// What a fake Windows holds.
    #[derive(Default)]
    struct Windows {
        value: u32,
        /// Set to refuse every set, as an update that moved the action would.
        refuse: bool,
        writes: Vec<u32>,
        reads: usize,
    }

    #[derive(Clone, Default)]
    struct FakeSetting(Arc<Mutex<Windows>>);

    impl GestureSetting for FakeSetting {
        fn read(&mut self) -> Result<u32, String> {
            let mut windows = self.0.lock().unwrap();
            windows.reads += 1;
            Ok(windows.value)
        }
        fn write(&mut self, value: u32) -> Result<(), String> {
            let mut windows = self.0.lock().unwrap();
            if windows.refuse {
                return Err("The parameter is incorrect. (os error 87)".into());
            }
            windows.writes.push(value);
            windows.value = value;
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct FakeOriginal(Arc<Mutex<Option<u32>>>);

    impl OriginalValue for FakeOriginal {
        fn load(&self) -> Option<u32> {
            *self.0.lock().unwrap()
        }
        fn save(&self, value: u32) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(value);
            Ok(())
        }
        fn clear(&self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    fn setup(setting: &FakeSetting, original: &FakeOriginal) -> TouchGestureSetup {
        TouchGestureSetup {
            supported: true,
            setting: Box::new(setting.clone()),
            original: Box::new(original.clone()),
        }
    }

    fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !check() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The window manager's thread over an in-memory service that keeps settings.
    struct Following {
        fronts: mpsc::Sender<bool>,
        stop: Arc<AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
        store: Arc<MemorySettings>,
        api: local::MemoryLocalConnector,
        _service: RunningService,
    }

    impl Following {
        fn start(setup: TouchGestureSetup) -> Following {
            let (listener, api) = local::pair();
            let store = Arc::new(MemorySettings::default());
            let service = HostApiService::new(Arc::new(FakeAndroids::default()), "test service")
                .with_android_part::<FakeAndroid>()
                .with_settings(store.clone(), Default::default());
            let service = RunningService::start_service(Box::new(listener), service);
            let (fronts, rx) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let (gestures, _) = TouchGestures::start(setup);
            let connector: Box<dyn Connector> = Box::new(api.clone());
            let flag = Arc::clone(&stop);
            let gestures_service = Box::new(ServiceGestures::new(connector));
            let thread = thread::spawn(move || follow(gestures_service, rx, gestures, flag, None));
            Following {
                fronts,
                stop,
                thread: Some(thread),
                store,
                api,
                _service: service,
            }
        }

        fn reported(&self) -> TouchGesturesState {
            let mut api = self.api.clone();
            HostApiClient::connect(&mut api, "test", ANSWER)
                .unwrap()
                .settings(&dsa_host_core::host_api::NoGuestSettings)
                .unwrap()
                .touch_gestures
        }

        fn end(self) {
            let Following {
                fronts,
                stop,
                thread,
                ..
            } = self;
            stop.store(true, Ordering::SeqCst);
            // The window manager's thread ends: its sender goes, which wakes this one.
            drop(fronts);
            if let Some(thread) = thread {
                thread.join().unwrap();
            }
        }
    }

    #[test]
    fn nfr3_the_gestures_thread_sleeps_with_no_time_limit_while_nothing_waits() {
        let now = Instant::now();
        // The service has the state and no window left the front: no wake is due.
        assert_eq!(wake_at(None, None), None);
        // A window left the front: the gestures go back on at their moment.
        assert_eq!(wake_at(Some(now + SETTLE), None), Some(now + SETTLE));
        // The service could not be reached: the next try.
        assert_eq!(wake_at(None, Some(now + RETRY)), Some(now + RETRY));
        assert_eq!(
            wake_at(Some(now + SETTLE), Some(now + RETRY)),
            Some(now + SETTLE)
        );
    }

    #[test]
    fn fr5_touch_gestures_are_off_only_while_a_task_window_is_in_front() {
        let setting = FakeSetting::default();
        setting.0.lock().unwrap().value = 1;
        let original = FakeOriginal::default();
        let following = Following::start(setup(&setting, &original));
        wait_until(
            "the window manager to say the gestures can be turned off",
            || following.reported() == TouchGesturesState::Available,
        );

        // A task window comes to the front: the gestures go off, with the user's value kept.
        following.fronts.send(true).unwrap();
        wait_until("the gestures to go off", || {
            setting.0.lock().unwrap().value == 0
        });
        assert_eq!(original.load(), Some(1));

        // Another window comes to the front: the user's value is back, and nothing is kept.
        following.fronts.send(false).unwrap();
        wait_until("the user's value to be back", || {
            setting.0.lock().unwrap().value == 1
        });
        wait_until("nothing to be kept", || original.load().is_none());

        // Moving from one task window to another leaves them off throughout.
        following.fronts.send(true).unwrap();
        wait_until("the gestures to go off again", || {
            setting.0.lock().unwrap().value == 0
        });
        let writes = setting.0.lock().unwrap().writes.len();
        following.fronts.send(false).unwrap();
        following.fronts.send(true).unwrap();
        thread::sleep(SETTLE * 3);
        assert_eq!(setting.0.lock().unwrap().writes.len(), writes);
        assert_eq!(setting.0.lock().unwrap().value, 0);
        following.fronts.send(false).unwrap();
        wait_until("the user's value to be back", || {
            setting.0.lock().unwrap().value == 1
        });

        // With the setting off, a task window in front leaves the gestures as they are.
        following
            .store
            .set(
                "test",
                &Settings {
                    touch_gestures_off: false,
                    ..Settings::default()
                },
            )
            .unwrap();
        let writes = setting.0.lock().unwrap().writes.len();
        following.fronts.send(true).unwrap();
        thread::sleep(SETTLE * 3);
        assert_eq!(setting.0.lock().unwrap().value, 1);
        assert_eq!(setting.0.lock().unwrap().writes.len(), writes);
        following.fronts.send(false).unwrap();

        // Ending with a task window in front puts the user's value back.
        following.store.set("test", &Settings::default()).unwrap();
        following.fronts.send(true).unwrap();
        wait_until("the gestures to go off", || {
            setting.0.lock().unwrap().value == 0
        });
        following.end();
        assert_eq!(setting.0.lock().unwrap().value, 1);
        assert_eq!(original.load(), None);
    }

    #[test]
    fn fr5_a_window_manager_that_ended_with_the_gestures_off_puts_them_back_when_it_starts() {
        // The last run turned them off and then crashed: Windows reads 0, the record says 2.
        let setting = FakeSetting::default();
        setting.0.lock().unwrap().value = 0;
        let original = FakeOriginal::default();
        original.save(2).unwrap();
        let (gestures, notes) = TouchGestures::start(setup(&setting, &original));
        assert_eq!(setting.0.lock().unwrap().value, 2);
        assert_eq!(original.load(), None);
        assert_eq!(gestures.state(), &TouchGesturesState::Available);
        assert!(
            notes.iter().any(|line| line.contains("value 2 is back")),
            "{notes:?}"
        );
    }

    #[test]
    fn fr5_a_refused_call_disables_the_setting_with_the_reason() {
        let setting = FakeSetting::default();
        {
            let mut windows = setting.0.lock().unwrap();
            windows.value = 1;
            windows.refuse = true;
        }
        let original = FakeOriginal::default();
        let following = Following::start(setup(&setting, &original));
        following.fronts.send(true).unwrap();
        wait_until("the window manager to say Windows refused", || {
            matches!(following.reported(), TouchGesturesState::Failed(_))
        });
        let TouchGesturesState::Failed(why) = following.reported() else {
            unreachable!()
        };
        assert!(why.contains("os error 87"), "{why}");
        assert_eq!(
            setting.0.lock().unwrap().value,
            1,
            "left as the user has it"
        );
        assert_eq!(original.load(), None, "nothing to put back");

        // Nothing is tried again while the window manager runs.
        let reads = setting.0.lock().unwrap().reads;
        following.fronts.send(false).unwrap();
        following.fronts.send(true).unwrap();
        thread::sleep(SETTLE * 3);
        assert_eq!(setting.0.lock().unwrap().reads, reads);
        following.end();
    }

    #[test]
    fn fr5_windows_without_the_gestures_is_left_alone_and_the_setting_hidden() {
        let setting = FakeSetting::default();
        setting.0.lock().unwrap().value = 7;
        let original = FakeOriginal::default();
        let following = Following::start(TouchGestureSetup {
            supported: false,
            ..setup(&setting, &original)
        });
        wait_until("the window manager to say there are no gestures", || {
            following.reported() == TouchGesturesState::Unsupported
        });
        following.fronts.send(true).unwrap();
        thread::sleep(SETTLE * 3);
        following.end();
        let windows = setting.0.lock().unwrap();
        assert_eq!((windows.reads, windows.writes.len()), (0, 0));
    }

    #[test]
    fn fr5_gestures_the_user_has_off_already_are_left_alone() {
        let setting = FakeSetting::default();
        let original = FakeOriginal::default();
        let (mut gestures, _) = TouchGestures::start(setup(&setting, &original));
        assert!(gestures.in_front(true).is_empty());
        assert!(!gestures.holding_off());
        assert!(gestures.not_in_front().is_empty());
        assert!(setting.0.lock().unwrap().writes.is_empty());
        assert_eq!(original.load(), None);
    }

    #[test]
    fn fr5_the_users_value_is_kept_in_a_file_until_it_is_back() {
        let dir = std::env::temp_dir().join(format!("dsa-touch-gestures-{}", std::process::id()));
        let file = OriginalFile(dir.join("touch-gestures-original.txt"));
        assert_eq!(file.load(), None);
        file.save(1).unwrap();
        assert_eq!(OriginalFile(file.0.clone()).load(), Some(1));
        file.clear().unwrap();
        assert_eq!(file.load(), None);
        file.clear().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
