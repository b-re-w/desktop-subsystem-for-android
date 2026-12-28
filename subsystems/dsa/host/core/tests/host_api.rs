//! The local API over the in-memory transport, where the test chooses each caller's user.

use std::sync::Arc;
use std::time::Duration;

use dsa_host_core::android_api::conformance::{
    FakeAndroid, FakeAndroids, PlainGuests, RunningService,
};
use dsa_host_core::android_api::{AndroidClient, AndroidService};
use dsa_host_core::android_settings::{AndroidMachineOptions, AndroidOptionsOf, AndroidSettings};
use dsa_host_core::host_api::{
    GiveUp, GivenLogReader, HostApiClient, LogReader, PerUser, UserAndroid, UserAndroids,
    UserGuest, UserGuests,
};
use dsa_host_core::ime::ImeEvent;
use dsa_host_core::input::PointerEvent;
use dsa_host_core::keys::KeyEvent;
use dsa_host_core::session::SessionState;
use dsa_host_core::tasks::TaskRequestError;
use dsa_transport::local::{self, MemoryLocalConnector, Peer};
use dsa_transport::{Connection, Connector, TransportError};

const WAIT: Duration = Duration::from_secs(10);

fn memory_local_pair() -> dsa_host_core::android_api::conformance::LocalPair {
    let (listener, connector) = local::pair();
    (Box::new(listener), Box::new(connector), "test".into())
}

dsa_host_core::host_api_conformance!(memory_local_pair());
dsa_host_core::android_api_conformance!(memory_local_pair());

/// Connects as a chosen user, as if the OS had reported that user.
struct As(MemoryLocalConnector, &'static str);

impl Connector for As {
    fn connect(&mut self, _: Duration) -> Result<Box<dyn Connection>, TransportError> {
        self.0.connect_as(Peer {
            user: self.1.into(),
            administrator: false,
        })
    }
}

/// Connects as a chosen user acting as an administrator, or not.
struct AsAdmin(MemoryLocalConnector, &'static str, bool);

impl Connector for AsAdmin {
    fn connect(&mut self, _: Duration) -> Result<Box<dyn Connection>, TransportError> {
        self.0.connect_as(Peer {
            user: self.1.into(),
            administrator: self.2,
        })
    }
}

fn settings_service(
    listener: local::MemoryLocalListener,
) -> (RunningService, Arc<dsa_host_core::settings::MemorySettings>) {
    use dsa_host_core::host_api::{HostApiService, ServiceFacts};
    let store = Arc::new(dsa_host_core::settings::MemorySettings::default());
    let service = HostApiService::new(Arc::new(FakeAndroids::default()), "test service")
        .with_android_part::<dsa_host_core::android_api::conformance::FakeAndroid>()
        .with_settings(store.clone(), ServiceFacts::default());
    (
        RunningService::start_service(Box::new(listener), service),
        store,
    )
}

/// The host's maintenance is no user with an Android: on Windows it is SYSTEM, on Linux root.
#[test]
fn x_fr38_whoever_the_hosts_maintenance_runs_as_has_the_service_tidy() {
    use dsa_host_core::host_api::{ClientError, HostApiService};
    use std::sync::atomic::{AtomicUsize, Ordering};
    for who in ["S-1-5-18", "uid:0"] {
        let (listener, connector) = local::pair();
        let times = Arc::new(AtomicUsize::new(0));
        let tidies = Arc::clone(&times);
        let guests = FakeAndroids {
            refused: vec![who.into()],
            ..FakeAndroids::default()
        };
        let service = HostApiService::new(Arc::new(guests), "test service")
            .with_android_part::<dsa_host_core::android_api::conformance::FakeAndroid>()
            .with_tidies(Arc::new(move || {
                match tidies.fetch_add(1, Ordering::SeqCst) {
                    0 => Ok(()),
                    _ => Err("a file is in use".into()),
                }
            }));
        let _service = RunningService::start_service(Box::new(listener), service);
        let mut client =
            HostApiClient::connect(&mut AsAdmin(connector, who, true), "a", WAIT).unwrap();
        client.tidy_system(WAIT).unwrap();
        match client.tidy_system(WAIT) {
            Err(ClientError::Service { detail, .. }) => assert_eq!(detail, "a file is in use"),
            other => panic!("expected why nothing went, got {other:?}"),
        }
        assert_eq!(times.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn fr17_only_an_administrator_changes_the_machines_update_settings() {
    use dsa_host_core::host_api::ClientError;
    use dsa_host_core::settings::{Settings, SettingsStore};
    use dsa_protocol::host_api::types::ErrorCode;
    let (listener, connector) = local::pair();
    let (_service, store) = settings_service(listener);
    let mut user =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap();
    let off = Settings {
        program_updates: false,
        ..Settings::default()
    };
    match user.set_settings(&off, &dsa_host_core::android_api::SETTINGS_WIRE) {
        Err(ClientError::Service { code, detail }) => {
            assert_eq!(code, ErrorCode::NotAllowed);
            assert!(detail.contains("only an administrator"), "{detail}");
            assert!(detail.contains("program updates"), "{detail}");
        }
        other => panic!("expected the service to refuse, got {other:?}"),
    }
    assert!(store.machine().program_updates, "nothing changed");
    assert_eq!(store.get("alice").unwrap(), Settings::default());

    // The user's own settings stay theirs to change, with the machine's left as they are.
    let mine = user
        .set_settings(
            &Settings {
                render_gpu: "integrated".into(),
                freeze: true,
                ..Settings::default()
            },
            &dsa_host_core::android_api::SETTINGS_WIRE,
        )
        .unwrap();
    assert_eq!(mine.settings.render_gpu, "integrated");

    let mut admin =
        HostApiClient::connect(&mut AsAdmin(connector, "bob", true), "b", WAIT).unwrap();
    let changed = admin
        .set_settings(&off, &dsa_host_core::android_api::SETTINGS_WIRE)
        .unwrap();
    assert!(!changed.settings.program_updates);
    assert!(!store.machine().program_updates);
}

#[test]
fn fr19_the_trace_switches_are_machine_settings_only_an_administrator_changes() {
    use dsa_host_core::host_api::ClientError;
    use dsa_host_core::settings::{Settings, SettingsStore};
    let (listener, connector) = local::pair();
    let (_service, store) = settings_service(listener);
    let traced = Settings {
        input_trace: true,
        resize_trace: true,
        ..Settings::default()
    };
    let mut user =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap();
    match user.set_settings(&traced, &dsa_host_core::android_api::SETTINGS_WIRE) {
        Err(ClientError::Service { detail, .. }) => {
            assert!(detail.contains("input trace"), "{detail}");
        }
        other => panic!("expected the service to refuse, got {other:?}"),
    }
    assert!(!store.machine().input_trace);
    let mut admin =
        HostApiClient::connect(&mut AsAdmin(connector, "bob", true), "b", WAIT).unwrap();
    let changed = admin
        .set_settings(&traced, &dsa_host_core::android_api::SETTINGS_WIRE)
        .unwrap();
    assert!(changed.settings.input_trace && changed.settings.resize_trace);
    // Every user reads them, so their processes trace too.
    assert!(
        user.settings(&dsa_host_core::android_api::SETTINGS_WIRE)
            .unwrap()
            .settings
            .input_trace
    );
}

#[test]
fn fr28_the_network_is_reported_with_the_settings_of_the_user_who_asks() {
    use dsa_host_core::host_api::{HostApiService, NetworkStatus, ServiceFacts};
    use dsa_host_core::settings::{Settings, SettingsStore};
    let (listener, connector) = local::pair();
    let store = Arc::new(dsa_host_core::settings::MemorySettings::default());
    // Alice's Android runs; Bob's is not running.
    let androids = Arc::new(FakeAndroids::default());
    let alices = NetworkStatus {
        addresses: vec!["192.168.0.7".into(), "2001:db8::7".into()],
        gateway: "192.168.0.1".into(),
        ..on_the_hosts_network()
    };
    for (user, network) in [("alice", alices.clone()), ("bob", NetworkStatus::off())] {
        androids.guest(user).unwrap();
        androids.of(user).unwrap().set_network(network);
    }
    let service = HostApiService::new(androids, "test service")
        .with_android_part::<dsa_host_core::android_api::conformance::FakeAndroid>()
        .with_settings(store.clone(), ServiceFacts::default());
    let _service = RunningService::start_service(Box::new(listener), service);

    let mut alice =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap();
    let report = alice
        .settings(&dsa_host_core::android_api::SETTINGS_WIRE)
        .unwrap();
    assert_eq!(report.network, Some(alices.clone()));

    // Any user changes a setting of their own without being an administrator, and the network
    // comes with the answer.
    let changed = alice
        .set_settings(
            &Settings {
                host_certificates: false,
                ..report.settings.clone()
            },
            &dsa_host_core::android_api::SETTINGS_WIRE,
        )
        .unwrap();
    assert!(!changed.settings.host_certificates);
    assert_eq!(changed.network, Some(alices));
    assert!(!store.get("alice").unwrap().host_certificates);
    assert!(store.get("bob").unwrap().host_certificates);

    let mut bob = HostApiClient::connect(&mut AsAdmin(connector, "bob", false), "b", WAIT).unwrap();
    assert_eq!(
        bob.settings(&dsa_host_core::android_api::SETTINGS_WIRE)
            .unwrap()
            .network
            .unwrap()
            .mode,
        NetworkStatus::OFF
    );
}

/// The host's network as the settings report it, for an Android whose apps are on it.
fn on_the_hosts_network() -> dsa_host_core::host_api::NetworkStatus {
    use dsa_host_core::host_api::NetworkStatus;
    NetworkStatus {
        mode: NetworkStatus::HOST.into(),
        dns_servers: vec!["192.168.0.1".into(), "2001:db8::53".into()],
        connection: dsa_protocol::host_api::types::HostConnectionKind::Wifi,
        listening_ports: vec![8080, 9090],
        ..NetworkStatus::default()
    }
}

#[test]
fn fr28_a_user_opens_a_port_of_their_app_and_it_is_kept_for_them_alone() {
    use dsa_host_core::android_settings::AndroidSettings;
    use dsa_host_core::host_api::{ClientError, HostApiService, NetworkStatus, ServiceFacts};
    use dsa_host_core::settings::{MemorySettings, SettingsStore};
    use dsa_protocol::host_api::types::{ErrorCode, GuestPort, SetGuestPort};
    let (listener, connector) = local::pair();
    let androids = Arc::new(FakeAndroids::default());
    let store: Arc<dyn SettingsStore> = Arc::new(MemorySettings::default());
    let row = |owner: &str, changeable| GuestPort {
        port: 8080,
        owner: owner.into(),
        name: "Notes".into(),
        listening: true,
        host_port: 8080,
        changeable,
        ..Default::default()
    };
    for user in ["alice", "bob"] {
        androids.guest(user).unwrap();
        (androids.of(user).unwrap()).set_network(NetworkStatus {
            ports: vec![
                row("com.example.notes", true),
                row("", false),
                // Its server for datagrams at another number.
                GuestPort {
                    port: 5353,
                    udp: true,
                    host_port: 5353,
                    ..row("com.example.notes", true)
                },
            ],
            ..on_the_hosts_network()
        });
    }
    let service = HostApiService::new(Arc::clone(&androids) as _, "test service")
        .with_android_part::<dsa_host_core::android_api::conformance::FakeAndroid>()
        .with_settings(Arc::clone(&store), ServiceFacts::default());
    let _service = RunningService::start_service(Box::new(listener), service);
    let mut alice =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap();
    let report = alice.settings(&dsa_host_core::android_api::SETTINGS_WIRE);
    assert_eq!(report.unwrap().network.unwrap().ports.len(), 3);

    let set = |owner: &str, port, open, host_port| SetGuestPort {
        owner: owner.into(),
        port,
        open,
        host_port,
        udp: false,
    };
    alice
        .set_guest_port(set("com.example.notes", 8080, true, 9090))
        .unwrap();
    let kept = store.localhost_ports("alice").unwrap();
    let choice = kept.get("com.example.notes", 8080).unwrap();
    assert!(choice.open);
    assert_eq!(choice.host_port, Some(9090));
    let told = |user: &str| (androids.of(user).unwrap().localhost_ports.lock().unwrap()).clone();
    assert_eq!(told("alice"), kept);
    // The other user of the computer has the same app, whose port stays closed.
    assert!(store.localhost_ports("bob").unwrap().is_empty());
    assert!(told("bob").is_empty());

    // An app that has no such port, nobody's port, and numbers that are no port.
    for wrong in [
        set("com.example.maps", 8080, true, 0),
        set("com.example.notes", 9999, true, 0),
        set("", 8080, true, 0),
        set("com.example.notes", 0, true, 0),
        // It listens there for datagrams, and for connections at the other.
        set("com.example.notes", 5353, true, 0),
        SetGuestPort {
            udp: true,
            ..set("com.example.notes", 8080, true, 0)
        },
        set("com.example.notes", 8080, true, 70_000),
    ] {
        let refused = alice.set_guest_port(wrong.clone()).unwrap_err();
        assert!(
            matches!(&refused, ClientError::Service { code, .. } if *code == ErrorCode::InvalidSetting),
            "{wrong:?}: {refused:?}"
        );
    }
    alice
        .set_guest_port(set("com.example.notes", 8080, false, 0))
        .unwrap();
    assert!(store.localhost_ports("alice").unwrap().is_empty());
    assert!(told("alice").is_empty());
    alice
        .set_guest_port(SetGuestPort {
            udp: true,
            ..set("com.example.notes", 5353, true, 0)
        })
        .unwrap();
    let port = "5353/udp".parse::<dsx_api::guest_ports::Port>().unwrap();
    let kept = store.localhost_ports("alice").unwrap();
    assert!(kept.get("com.example.notes", port).unwrap().open);
    assert!(kept.get("com.example.notes", 5353).is_none());
    assert_eq!(told("alice"), kept);
}

#[test]
fn fr28_what_was_chosen_is_followed_after_a_restart_and_forgotten_with_the_app() {
    use dsa_host_core::android_api::conformance::FakeAndroid;
    use dsa_host_core::android_settings::AndroidSettings;
    use dsa_host_core::settings::{MemorySettings, SettingsStore};
    use dsx_api::guest_ports::Choice;
    let store: Arc<dyn SettingsStore> = Arc::new(MemorySettings::default());
    let open = Choice::default_of(true);
    for app in ["com.example.maps", "com.example.notes"] {
        (store.set_localhost_port("alice", app, 8080.into(), open)).unwrap();
    }
    let android = FakeAndroid::default();
    dsa_host_core::localhost_ports::follow(&android, &store, "alice");
    let told = android.localhost_ports.lock().unwrap().clone();
    assert_eq!(told, store.localhost_ports("alice").unwrap());
    assert_eq!(told.owners().count(), 2);
    let forget = android.forget_localhost_ports.lock().unwrap().clone();
    forget.unwrap()(&["com.example.notes".to_string()]);
    let kept = store.localhost_ports("alice").unwrap();
    assert_eq!(kept.owners().collect::<Vec<_>>(), ["com.example.maps"]);
}

#[test]
fn fr28_the_settings_report_the_connection_dns_and_listening_ports_and_say_when_they_change() {
    use dsa_host_core::host_api::{HostApiService, NetworkStatus, ServiceFacts, StatusNews};
    use dsa_protocol::host_api::types::HostConnectionKind;
    let (listener, connector) = local::pair();
    let androids = Arc::new(FakeAndroids::default());
    androids.guest("alice").unwrap();
    let alices = androids.of("alice").unwrap();
    alices.set_network(on_the_hosts_network());
    let service = HostApiService::new(androids, "test service")
        .with_android_part::<dsa_host_core::android_api::conformance::FakeAndroid>()
        .with_settings(
            Arc::new(dsa_host_core::settings::MemorySettings::default()),
            ServiceFacts::default(),
        );
    let _service = RunningService::start_service(Box::new(listener), service);
    let connect = || {
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap()
    };
    let mut alice = connect();
    let mut network = || {
        let report = alice.settings(&dsa_host_core::android_api::SETTINGS_WIRE);
        report.unwrap().network.unwrap()
    };
    assert_eq!(network(), on_the_hosts_network());

    let mut news = connect().watch_status().unwrap();
    assert!(matches!(news.next(WAIT), Ok(Some(StatusNews::Status(_)))));
    // Each of the three alone is news, and is reported then.
    let changes = [
        NetworkStatus {
            connection: HostConnectionKind::Wired,
            ..on_the_hosts_network()
        },
        NetworkStatus {
            dns_servers: vec!["9.9.9.9".into()],
            ..on_the_hosts_network()
        },
        NetworkStatus {
            listening_ports: vec![9090],
            ..on_the_hosts_network()
        },
    ];
    for change in changes {
        alices.set_network(change.clone());
        assert!(matches!(
            news.next(WAIT),
            Ok(Some(StatusNews::SettingsChanged))
        ));
        assert_eq!(network(), change);
    }
}

#[test]
fn pr5_each_user_reaches_only_their_own_android() {
    let (listener, connector) = local::pair();
    let androids = Arc::new(FakeAndroids::default());
    let _service = RunningService::start(Box::new(listener), androids.clone());
    let mut alice = HostApiClient::connect(&mut As(connector.clone(), "alice"), "a", WAIT).unwrap();
    let mut bob = HostApiClient::connect(&mut As(connector, "bob"), "b", WAIT).unwrap();

    alice.start().unwrap();
    assert_eq!(androids.of("alice").unwrap().state(), SessionState::Active);
    assert_eq!(bob.status().unwrap().state, SessionState::Stopped);
    assert_eq!(androids.of("bob").unwrap().state(), SessionState::Stopped);

    bob.stop().unwrap();
    assert_eq!(
        alice.status().unwrap().state,
        SessionState::Active,
        "bob's stop must not reach alice's Android"
    );
}

#[test]
fn pr5_each_user_gets_one_android_created_on_first_use() {
    let created = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = Arc::clone(&created);
    let per_user = PerUser::new(move |user: &str| {
        log.lock().unwrap().push(user.to_string());
        Ok(Arc::new(FakeAndroid::new()) as Arc<dyn UserAndroid>)
    });
    let first = per_user.android("alice").unwrap();
    first.start();
    assert_eq!(
        per_user.android("alice").unwrap().state(),
        SessionState::Active
    );
    per_user.android("bob").unwrap();
    assert_eq!(*created.lock().unwrap(), vec!["alice", "bob"]);
}

#[test]
fn pr5_a_user_the_factory_refuses_is_retried_on_the_next_request() {
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counter = Arc::clone(&calls);
    let per_user = PerUser::new(move |_: &str| {
        if counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            Err("the VM image is still being installed".to_string())
        } else {
            Ok(Arc::new(FakeAndroid::new()) as Arc<dyn UserAndroid>)
        }
    });
    assert!(per_user.android("alice").is_err());
    assert!(per_user.android("alice").is_ok());
}

/// Whatever making one user's Android waits for, everybody else is answered, the service can
/// stop, and the user has one Android however many ask for it meanwhile.
#[test]
fn pr5_the_service_answers_while_a_users_android_is_being_made() {
    use std::sync::mpsc;
    let (begun, begins) = mpsc::channel();
    let (go, waits) = mpsc::channel::<()>();
    let (begun, waits) = (std::sync::Mutex::new(begun), std::sync::Mutex::new(waits));
    let per_user = Arc::new(PerUser::new(move |user: &str| {
        if user == "alice" {
            begun.lock().unwrap().send(()).unwrap();
            waits.lock().unwrap().recv().unwrap();
        }
        Ok(Arc::new(FakeAndroid::new()) as Arc<dyn UserAndroid>)
    }));
    let bob = per_user.android("bob").unwrap();
    bob.start();
    let ask = || {
        let per_user = Arc::clone(&per_user);
        std::thread::spawn(move || per_user.android("alice").unwrap())
    };
    let first = ask();
    begins.recv().unwrap();
    let second = ask();
    // Alice's is being made until this test says so.
    let (answered, answers) = mpsc::channel();
    let others = Arc::clone(&per_user);
    std::thread::spawn(move || {
        let running = others.running();
        let bobs = others.android("bob").unwrap();
        let left = others.stop_all(Duration::from_secs(5));
        answered.send((running, bobs.state(), left)).unwrap();
    });
    let (running, bobs, left) = answers
        .recv_timeout(Duration::from_secs(20))
        .expect("the service answers meanwhile");
    assert_eq!(running, [("bob".to_string(), SessionState::Active)]);
    assert_eq!(bobs, SessionState::Stopped);
    assert!(left.is_empty(), "{left:?}");
    go.send(()).unwrap();
    // A second one would wait for ever, as nothing more is sent.
    assert!(Arc::ptr_eq(&first.join().unwrap(), &second.join().unwrap()));
}

#[test]
fn fr2_stopping_the_service_stops_every_users_android() {
    let per_user = PerUser::new(|_: &str| Ok(Arc::new(FakeAndroid::new()) as Arc<dyn UserAndroid>));
    let alice = per_user.android("alice").unwrap();
    let bob = per_user.android("bob").unwrap();
    alice.start();
    bob.start();
    let not_stopped = per_user.stop_all(Duration::from_secs(5));
    assert!(not_stopped.is_empty(), "{not_stopped:?}");
    assert_eq!(alice.state(), SessionState::Stopped);
    assert_eq!(bob.state(), SessionState::Stopped);
}

/// An Android with news about an update.
struct Notifying;

impl UserGuest for Notifying {
    type Subsystem = dsa_host_core::host_api::Dsa;

    fn state(&self) -> SessionState {
        SessionState::Stopped
    }

    fn last_reason(&self) -> Option<String> {
        None
    }

    fn start(&self) {}

    fn stop(&self) {}

    fn update_notice(&self) -> Option<String> {
        Some("Android 16.0.3 is downloaded and will be used at the next start".into())
    }

    fn pointer(&self, _: &PointerEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn key(&self, _: &KeyEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn ime(&self, _: &ImeEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn capture_frame(
        &self,
        _: i32,
        _: u64,
        _: dsa_host_core::screenshot::CaptureAsk,
    ) -> Result<bool, dsa_host_core::tasks::TaskRequestError> {
        Ok(false)
    }

    fn ready_task(&self, _: i32) {}

    fn captured(
        &self,
        _: &dsa_host_core::input::CaptureInput,
    ) -> Result<(), dsa_host_core::tasks::TaskRequestError> {
        Ok(())
    }

    fn share_clipboard(&self, _: bool) {}
}

impl UserAndroid for Notifying {
    fn host_clipboard(&self, _: String) {}

    fn watch_clipboard(&self) -> Option<dsa_host_core::queue::Receiver<String>> {
        None
    }
}

#[test]
fn fr14_the_user_is_told_about_an_update_through_the_local_api() {
    let (listener, mut connector) = local::pair();
    let androids = Arc::new(PerUser::new(|_: &str| {
        Ok(Arc::new(Notifying) as Arc<dyn UserAndroid>)
    }));
    let _service = RunningService::start(Box::new(listener), androids);
    let mut client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();
    let status = client.status().unwrap();
    assert_eq!(
        status.update_notice.as_deref(),
        Some("Android 16.0.3 is downloaded and will be used at the next start")
    );
    assert_eq!(status.last_reason, None);
}

struct CrashedAndroid {
    state: std::sync::Mutex<SessionState>,
    reason: std::sync::Mutex<Option<String>>,
}

impl UserGuest for CrashedAndroid {
    type Subsystem = dsa_host_core::host_api::Dsa;

    fn state(&self) -> SessionState {
        *self.state.lock().unwrap()
    }

    fn last_reason(&self) -> Option<String> {
        self.reason.lock().unwrap().clone()
    }

    fn start(&self) {
        *self.state.lock().unwrap() = SessionState::Active;
        *self.reason.lock().unwrap() = None;
    }

    fn stop(&self) {
        *self.state.lock().unwrap() = SessionState::Stopped;
        *self.reason.lock().unwrap() = Some("stopped on request".into());
    }

    fn pointer(&self, _: &PointerEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn key(&self, _: &KeyEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn ime(&self, _: &ImeEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn capture_frame(
        &self,
        _: i32,
        _: u64,
        _: dsa_host_core::screenshot::CaptureAsk,
    ) -> Result<bool, dsa_host_core::tasks::TaskRequestError> {
        Ok(false)
    }

    fn ready_task(&self, _: i32) {}

    fn captured(
        &self,
        _: &dsa_host_core::input::CaptureInput,
    ) -> Result<(), dsa_host_core::tasks::TaskRequestError> {
        Ok(())
    }

    fn share_clipboard(&self, _: bool) {}
}

impl UserAndroid for CrashedAndroid {
    fn host_clipboard(&self, _: String) {}

    fn watch_clipboard(&self) -> Option<dsa_host_core::queue::Receiver<String>> {
        None
    }
}

#[test]
fn nfr5_a_crashed_android_reports_stopped_and_can_start_again() {
    let (listener, mut connector) = local::pair();
    let android = Arc::new(CrashedAndroid {
        state: std::sync::Mutex::new(SessionState::Stopped),
        reason: std::sync::Mutex::new(None),
    });
    let androids = Arc::new(PerUser::new({
        let android = Arc::clone(&android);
        move |_: &str| Ok(android.clone() as Arc<dyn UserAndroid>)
    }));
    let _service = RunningService::start(Box::new(listener), androids);
    let mut client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();

    client.start().unwrap();
    assert_eq!(client.status().unwrap().state, SessionState::Active);

    // Simulate guest crash or channel loss by setting the guest state to Stopped with a cause.
    *android.state.lock().unwrap() = SessionState::Stopped;
    *android.reason.lock().unwrap() = Some("the control channel was lost: connection reset".into());

    let status = client.status().unwrap();
    assert_eq!(status.state, SessionState::Stopped);
    assert_eq!(
        status.last_reason.as_deref(),
        Some("the control channel was lost: connection reset")
    );

    // The user can start Android again.
    client.start().unwrap();
    assert_eq!(client.status().unwrap().state, SessionState::Active);
}

/// An Android that boots for a few status reads before it runs, or fails to boot.
struct Booting {
    state: std::sync::Mutex<SessionState>,
    reads_left: std::sync::Mutex<u32>,
    fails: bool,
    starts: std::sync::atomic::AtomicU32,
    /// Its system is still on its way, for which it goes on starting.
    getting: std::sync::atomic::AtomicBool,
    /// Rung at each step of a start or a stop, as a session rings its watchers.
    bells: dsa_host_core::queue::Bells,
}

impl Booting {
    fn new(state: SessionState, reads: u32, fails: bool) -> Booting {
        Booting {
            state: std::sync::Mutex::new(state),
            reads_left: std::sync::Mutex::new(reads),
            fails,
            starts: std::sync::atomic::AtomicU32::new(0),
            getting: std::sync::atomic::AtomicBool::new(false),
            bells: dsa_host_core::queue::Bells::default(),
        }
    }

    fn starts(&self) -> u32 {
        self.starts.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl UserGuest for Booting {
    type Subsystem = dsa_host_core::host_api::Dsa;

    fn state(&self) -> SessionState {
        let mut state = self.state.lock().unwrap();
        let mut left = self.reads_left.lock().unwrap();
        let is_held = self.getting.load(std::sync::atomic::Ordering::Relaxed);
        let moving = !is_held && matches!(*state, SessionState::Starting | SessionState::Stopping);
        if moving {
            if *left == 0 {
                *state = match *state {
                    SessionState::Starting if self.fails => SessionState::Stopped,
                    SessionState::Starting => SessionState::Active,
                    _ => SessionState::Stopped,
                };
            } else {
                *left -= 1;
            }
        }
        let now = *state;
        drop((state, left));
        // Each read is a step of the boot: the watch hears of it, as of a session's change.
        if moving {
            self.bells.ring();
        }
        now
    }

    fn ring_on_status_change(&self, bell: &dsa_host_core::queue::Bell) {
        self.bells.add(bell.clone());
    }

    fn last_reason(&self) -> Option<String> {
        self.fails
            .then(|| "the guest did not start: no disk".to_string())
    }

    fn start(&self) {
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut state = self.state.lock().unwrap();
        if *state == SessionState::Stopped {
            *state = SessionState::Starting;
            *self.reads_left.lock().unwrap() = 3;
        }
        drop(state);
        self.bells.ring();
    }

    fn getting(&self) -> Option<dsx_process::getting::Getting> {
        let is_so = self.getting.load(std::sync::atomic::Ordering::Relaxed);
        is_so.then_some(dsx_process::getting::Getting {
            left: Some(1 << 20),
            ..Default::default()
        })
    }

    fn stop(&self) {
        *self.state.lock().unwrap() = SessionState::Stopped;
        self.bells.ring();
    }

    fn pointer(&self, _: &PointerEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn key(&self, _: &KeyEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn ime(&self, _: &ImeEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn capture_frame(
        &self,
        _: i32,
        _: u64,
        _: dsa_host_core::screenshot::CaptureAsk,
    ) -> Result<bool, dsa_host_core::tasks::TaskRequestError> {
        Ok(false)
    }

    fn ready_task(&self, _: i32) {}

    fn captured(
        &self,
        _: &dsa_host_core::input::CaptureInput,
    ) -> Result<(), dsa_host_core::tasks::TaskRequestError> {
        Ok(())
    }

    fn share_clipboard(&self, _: bool) {}
}

impl UserAndroid for Booting {
    fn host_clipboard(&self, _: String) {}

    fn watch_clipboard(&self) -> Option<dsa_host_core::queue::Receiver<String>> {
        None
    }
}

fn booting_client(android: Arc<Booting>) -> (HostApiClient, MemoryLocalConnector, RunningService) {
    let (listener, mut connector) = local::pair();
    let androids = Arc::new(PerUser::new(move |_: &str| {
        Ok(Arc::clone(&android) as Arc<dyn UserAndroid>)
    }));
    let service = RunningService::start(Box::new(listener), androids);
    let client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();
    (client, connector, service)
}

/// A watch of the status on a connection of its own, which `ensure_running` waits on.
fn watch(
    connector: &mut MemoryLocalConnector,
) -> Result<dsa_host_core::host_api::StatusStream, dsa_host_core::host_api::ClientError> {
    HostApiClient::connect(connector, "test", WAIT)?.watch_status()
}

#[test]
fn fr7_opening_an_app_starts_a_stopped_android_and_waits_until_it_runs() {
    let android = Arc::new(Booting::new(SessionState::Stopped, 0, false));
    let (mut client, mut connector, _service) = booting_client(Arc::clone(&android));
    let mut seen = Vec::new();
    client
        .ensure_running(
            WAIT,
            || watch(&mut connector),
            |status| seen.push(status.state),
        )
        .expect("Android runs");
    assert_eq!(android.state(), SessionState::Active);
    assert_eq!(android.starts(), 1);
    assert_eq!(seen, vec![SessionState::Starting]);
}

#[test]
fn fr7_opening_an_app_while_android_runs_starts_nothing() {
    let android = Arc::new(Booting::new(SessionState::Active, 0, false));
    let (mut client, mut connector, _service) = booting_client(Arc::clone(&android));
    client
        .ensure_running(WAIT, || watch(&mut connector), |_| {})
        .expect("Android runs");
    assert_eq!(android.starts(), 0);
}

#[test]
fn fr7_opening_an_app_while_android_stops_starts_it_again_once_stopped() {
    let android = Arc::new(Booting::new(SessionState::Stopping, 2, false));
    let (mut client, mut connector, _service) = booting_client(Arc::clone(&android));
    client
        .ensure_running(WAIT, || watch(&mut connector), |_| {})
        .expect("Android runs");
    assert_eq!(android.state(), SessionState::Active);
    assert_eq!(android.starts(), 1);
}

fn booting_service(android: Arc<Booting>) -> (MemoryLocalConnector, RunningService) {
    let (listener, connector) = local::pair();
    let androids = Arc::new(PerUser::new(move |_: &str| {
        Ok(Arc::clone(&android) as Arc<dyn UserAndroid>)
    }));
    (
        connector,
        RunningService::start(Box::new(listener), androids),
    )
}

/// Two apps wait for the same start while Android's system comes. The user gives one up, and the other goes on. Once
/// nobody waits, the start ends, unless somebody asked for Android itself.
#[test]
fn x_fr37_an_app_that_is_given_up_takes_no_other_with_it() {
    for asks_for_android in [false, true] {
        let android = Arc::new(Booting::new(SessionState::Stopped, 0, false));
        android
            .getting
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let (connector, _service) = booting_service(Arc::clone(&android));
        let (shown, waits) = std::sync::mpsc::channel();
        let (over, ended) = std::sync::mpsc::channel();
        let apps: Vec<GiveUp> = (0..2)
            .map(|app| {
                let (mut connector, shown, over) = (connector.clone(), shown.clone(), over.clone());
                let gives_up = GiveUp::default();
                let its = gives_up.clone();
                std::thread::spawn(move || {
                    let mut told = 0;
                    let running = dsa_host_core::host_api::ensure_android_for_app(
                        &mut connector,
                        "test",
                        WAIT,
                        &its,
                        |_| {
                            told += 1;
                            if told == 1 {
                                shown.send(app).unwrap();
                            }
                        },
                    );
                    over.send((app, running.is_ok(), its.is_given())).unwrap();
                });
                // The next one finds the start under way.
                assert_eq!(waits.recv_timeout(WAIT), Ok(app));
                gives_up
            })
            .collect();
        if asks_for_android {
            HostApiClient::connect(&mut connector.clone(), "test", WAIT)
                .and_then(|mut client| client.start())
                .unwrap();
        }
        apps[0].give_up();
        assert_eq!(ended.recv_timeout(WAIT), Ok((0, false, true)));
        assert_eq!(android.state(), SessionState::Starting);
        assert!(ended.try_recv().is_err(), "the other one waits");
        apps[1].give_up();
        assert_eq!(ended.recv_timeout(WAIT), Ok((1, false, true)));
        if asks_for_android {
            assert_eq!(android.state(), SessionState::Starting);
            continue;
        }
        // It ends right after the connection does, which nothing tells of.
        let began = std::time::Instant::now();
        while android.state() != SessionState::Stopped {
            assert!(began.elapsed() < WAIT, "Android goes on starting");
            std::thread::yield_now();
        }
    }
}

#[test]
fn fr7_opening_an_app_from_its_window_program_starts_a_stopped_android_once() {
    let android = Arc::new(Booting::new(SessionState::Stopped, 0, false));
    let (mut connector, _service) = booting_service(Arc::clone(&android));
    let mut told = 0;
    dsa_host_core::host_api::ensure_android_for_app(
        &mut connector,
        "test",
        WAIT,
        &GiveUp::default(),
        |_| told += 1,
    )
    .expect("Android runs");
    assert_eq!(android.state(), SessionState::Active);
    assert_eq!(android.starts(), 1);
    assert_eq!(told, 1, "the wait is shown once");
}

#[test]
fn fr7_opening_an_app_from_its_window_program_on_a_running_android_waits_for_nothing() {
    let android = Arc::new(Booting::new(SessionState::Active, 0, false));
    let (mut connector, _service) = booting_service(Arc::clone(&android));
    let mut told = 0;
    dsa_host_core::host_api::ensure_android_for_app(
        &mut connector,
        "test",
        WAIT,
        &GiveUp::default(),
        |_| told += 1,
    )
    .expect("Android runs");
    assert_eq!(android.starts(), 0);
    assert_eq!(told, 0);
}

#[test]
fn fr7_opening_an_app_from_its_window_program_says_why_android_did_not_start() {
    let android = Arc::new(Booting::new(SessionState::Stopped, 0, true));
    let (mut connector, _service) = booting_service(android);
    let why = dsa_host_core::host_api::ensure_android_for_app(
        &mut connector,
        "test",
        WAIT,
        &GiveUp::default(),
        |_| {},
    )
    .expect_err("Android does not start");
    assert!(why.starts_with("Android did not start"), "{why}");
    assert!(why.contains("no disk"), "{why}");
}

/// An Android that runs but has stalled, and says why.
struct Stalled;

impl UserGuest for Stalled {
    type Subsystem = dsa_host_core::host_api::Dsa;

    fn state(&self) -> SessionState {
        SessionState::Stalled
    }

    fn last_reason(&self) -> Option<String> {
        None
    }

    fn problem(&self) -> Option<String> {
        Some("the window manager cannot start".into())
    }

    fn start(&self) {}

    fn stop(&self) {}

    fn pointer(&self, _: &PointerEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn key(&self, _: &KeyEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn ime(&self, _: &ImeEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn capture_frame(
        &self,
        _: i32,
        _: u64,
        _: dsa_host_core::screenshot::CaptureAsk,
    ) -> Result<bool, dsa_host_core::tasks::TaskRequestError> {
        Ok(false)
    }

    fn ready_task(&self, _: i32) {}

    fn captured(
        &self,
        _: &dsa_host_core::input::CaptureInput,
    ) -> Result<(), dsa_host_core::tasks::TaskRequestError> {
        Ok(())
    }

    fn share_clipboard(&self, _: bool) {}
}

impl UserAndroid for Stalled {
    fn host_clipboard(&self, _: String) {}

    fn watch_clipboard(&self) -> Option<dsa_host_core::queue::Receiver<String>> {
        None
    }
}

fn stalled_client() -> (HostApiClient, MemoryLocalConnector, RunningService) {
    let (listener, mut connector) = local::pair();
    let androids = Arc::new(PerUser::new(move |_: &str| {
        Ok(Arc::new(Stalled) as Arc<dyn UserAndroid>)
    }));
    let service = RunningService::start(Box::new(listener), androids);
    let client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();
    (client, connector, service)
}

#[test]
fn fr2_the_status_carries_the_stalled_state_and_the_problem() {
    let (mut client, _connector, _service) = stalled_client();
    let status = client.status().unwrap();
    assert_eq!(status.state, SessionState::Stalled);
    assert_eq!(
        status.problem.as_deref(),
        Some("the window manager cannot start")
    );
}

#[test]
fn fr7_opening_an_app_on_a_stalled_android_says_why_at_once() {
    let (mut client, mut connector, _service) = stalled_client();
    match client.ensure_running(WAIT, || watch(&mut connector), |_| {}) {
        Err(dsa_host_core::host_api::ClientError::Service { detail, .. }) => {
            assert!(detail.contains("window manager"), "{detail}")
        }
        other => panic!("expected the problem, got {other:?}"),
    }
}

#[test]
fn fr7_an_android_that_does_not_start_says_why() {
    let android = Arc::new(Booting::new(SessionState::Stopped, 0, true));
    let (mut client, mut connector, _service) = booting_client(android);
    match client.ensure_running(WAIT, || watch(&mut connector), |_| {}) {
        Err(dsa_host_core::host_api::ClientError::Service { detail, .. }) => {
            assert!(detail.contains("no disk"), "{detail}")
        }
        other => panic!("expected the reason, got {other:?}"),
    }
}

/// A folder of its own for one data reset test, empty.
fn reset_scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dsa-reset-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A data reset over the fake paths: each user's disk is `android.vhdx` in their root, and a
/// fresh one is a copy of `template` with the image version recorded beside it, unless
/// `fail` says why it cannot be made.
fn template_reset(
    paths: dsa_host_core::host_paths::FakeHostPaths,
    template: std::path::PathBuf,
    fail: Option<&'static str>,
) -> dsa_host_core::data_reset::TemplateDataDisk {
    use dsa_host_core::host_paths::HostPaths;
    dsa_host_core::data_reset::TemplateDataDisk::new(
        Box::new(move |user: &str| Ok(paths.user_data(user)?.join("android.vhdx"))),
        Box::new(move |disk: &std::path::Path| {
            if let Some(why) = fail {
                std::fs::write(disk, b"half a disk").unwrap();
                return Err(why.into());
            }
            std::fs::copy(&template, disk).map_err(|e| e.to_string())?;
            std::fs::write(disk.with_extension("image-version"), "2").map_err(|e| e.to_string())
        }),
    )
    .with_beside("image-version")
}

#[test]
fn fr31_a_data_reset_stops_android_and_gives_it_a_fresh_disk_keeping_the_image_and_settings() {
    use dsa_host_core::host_api::{HostApiService, ServiceFacts};
    use dsa_host_core::settings::{Settings, SettingsStore};
    use dsa_host_core::widgets::WidgetPlacements;
    let dir = reset_scratch("fresh");
    let paths =
        dsa_host_core::host_paths::FakeHostPaths::new(dir.join("machine"), dir.join("users"));
    let images = dir.join("machine").join("images");
    std::fs::create_dir_all(&images).unwrap();
    let template = images.join("disk.vhdx");
    std::fs::write(&template, b"fresh Android").unwrap();
    let user_root = dir.join("users").join("alice");
    std::fs::create_dir_all(&user_root).unwrap();
    std::fs::write(
        user_root.join("android.vhdx"),
        b"apps, accounts and their data",
    )
    .unwrap();
    std::fs::write(user_root.join("android.image-version"), "1").unwrap();

    let store = Arc::new(dsa_host_core::settings::MemorySettings::default());
    let chosen = Settings {
        clipboard: false,
        ..Settings::default()
    };
    store.set("alice", &chosen).unwrap();
    let androids = Arc::new(FakeAndroids::default());
    let placements = Arc::new(dsa_host_core::widgets::MemoryWidgetPlacements::default());
    placements
        .set("alice", 7, dsa_host_core::widgets::Placement::default())
        .unwrap();
    let (listener, connector) = local::pair();
    let service = HostApiService::new(androids.clone(), "test service")
        .with_android_part::<dsa_host_core::android_api::conformance::FakeAndroid>()
        .with_settings(store.clone(), ServiceFacts::default())
        .with_widget_placements(placements.clone())
        .with_data_reset(Arc::new(template_reset(paths, template.clone(), None)));
    let _service = RunningService::start_service(Box::new(listener), service);
    let mut client = HostApiClient::connect(&mut As(connector, "alice"), "a", WAIT).unwrap();
    client.start().unwrap();
    assert_eq!(androids.of("alice").unwrap().state(), SessionState::Active);

    client.reset_data().expect("the reset");
    assert_eq!(
        androids.of("alice").unwrap().state(),
        SessionState::Stopped,
        "Android was stopped first"
    );
    assert_eq!(
        std::fs::read(user_root.join("android.vhdx")).unwrap(),
        b"fresh Android",
        "the disk is a fresh copy of the image's template"
    );
    assert_eq!(
        std::fs::read_to_string(user_root.join("android.image-version")).unwrap(),
        "2"
    );
    assert!(
        !user_root.join("android.vhdx.before-reset").exists(),
        "the old disk is gone"
    );
    assert_eq!(
        std::fs::read(&template).unwrap(),
        b"fresh Android",
        "the image is untouched"
    );
    assert_eq!(store.get("alice").unwrap(), chosen, "the settings are kept");
    assert!(
        placements.all("alice").unwrap().is_empty(),
        "the widgets of the old data are forgotten"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fr31_a_reset_that_cannot_make_a_new_disk_keeps_the_old_one() {
    use dsa_host_core::host_api::{ClientError, HostApiService};
    let dir = reset_scratch("failed");
    let paths =
        dsa_host_core::host_paths::FakeHostPaths::new(dir.join("machine"), dir.join("users"));
    let user_root = dir.join("users").join("alice");
    std::fs::create_dir_all(&user_root).unwrap();
    std::fs::write(user_root.join("android.vhdx"), b"the user's data").unwrap();
    std::fs::write(user_root.join("android.image-version"), "1").unwrap();
    let (listener, connector) = local::pair();
    let service = HostApiService::new(Arc::new(FakeAndroids::default()), "test service")
        .with_android_part::<dsa_host_core::android_api::conformance::FakeAndroid>()
        .with_data_reset(Arc::new(template_reset(
            paths,
            dir.join("no-template"),
            Some("the disk is full"),
        )));
    let _service = RunningService::start_service(Box::new(listener), service);
    let mut client = HostApiClient::connect(&mut As(connector, "alice"), "a", WAIT).unwrap();
    match client.reset_data() {
        Err(ClientError::Service { detail, .. }) => {
            assert!(detail.contains("the disk is full"), "{detail}");
            assert!(detail.contains("old one was kept"), "{detail}");
        }
        other => panic!("expected the reset to fail, got {other:?}"),
    }
    assert_eq!(
        std::fs::read(user_root.join("android.vhdx")).unwrap(),
        b"the user's data"
    );
    assert_eq!(
        std::fs::read_to_string(user_root.join("android.image-version")).unwrap(),
        "1"
    );
    // The connection goes on serving.
    assert_eq!(client.status().unwrap().state, SessionState::Stopped);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fr31_a_service_that_cannot_reset_says_so() {
    use dsa_host_core::host_api::ClientError;
    use dsa_protocol::host_api::types::ErrorCode;
    let (listener, connector) = local::pair();
    let _service = RunningService::start(Box::new(listener), Arc::new(FakeAndroids::default()));
    let mut client = HostApiClient::connect(&mut As(connector, "alice"), "a", WAIT).unwrap();
    match client.reset_data() {
        Err(ClientError::Service { code, detail }) => {
            assert_eq!(code, ErrorCode::Unavailable);
            assert!(detail.contains("cannot reset"), "{detail}");
        }
        other => panic!("expected the service to refuse, got {other:?}"),
    }
}

#[test]
fn fr17_a_guests_own_machine_setting_is_the_administrators_to_change() {
    use dsa_host_core::host_api::{ClientError, HostApiService, ServiceFacts};
    use dsa_host_core::host_api_conformance::{
        made_up_settings, MadeUpGuestPart, MADE_UP_PRINTER, MADE_UP_SETTINGS,
    };
    use dsa_host_core::settings::{GuestValue, MemorySettings, Settings, SettingsStore};
    use dsa_protocol::host_api::types::ErrorCode;
    let (listener, connector) = local::pair();
    let store = Arc::new(MemorySettings::default());
    let service = HostApiService::new(Arc::new(PlainGuests::default()), "test service")
        .with_guest(MadeUpGuestPart)
        .with_settings(store.clone(), ServiceFacts::default());
    let _service = RunningService::start_service(Box::new(listener), service);
    let mut shared = Settings::default();
    shared
        .guest
        .machine
        .set(&MADE_UP_PRINTER, GuestValue::Bool(true));
    let mut user =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap();
    match user.set_settings(&shared, &MADE_UP_SETTINGS) {
        Err(ClientError::Service { code, detail }) => {
            assert_eq!(code, ErrorCode::NotAllowed);
            assert!(detail.contains("only an administrator"), "{detail}");
            // Named as the guest names it in the file, with spaces for its underscores.
            assert!(detail.contains("(shared printer)"), "{detail}");
        }
        other => panic!("expected the service to refuse, got {other:?}"),
    }
    assert_eq!(
        store.machine().guest.get(&MADE_UP_PRINTER),
        GuestValue::Bool(false),
        "nothing changed"
    );
    let mut admin =
        HostApiClient::connect(&mut AsAdmin(connector, "bob", true), "b", WAIT).unwrap();
    let changed = admin.set_settings(&shared, &MADE_UP_SETTINGS).unwrap();
    assert_eq!(
        made_up_settings(&changed.settings.guest).1,
        GuestValue::Bool(true)
    );
    // Every user reads it, as they read the computer's other settings.
    let read = user.settings(&MADE_UP_SETTINGS).unwrap().settings;
    assert_eq!(made_up_settings(&read.guest).1, GuestValue::Bool(true));
}

#[test]
fn fr15_only_an_administrator_chooses_the_release_channel_and_every_user_sees_it() {
    use dsa_host_core::host_api::ClientError;
    use dsa_host_core::settings::{Settings, SettingsStore};
    let (listener, connector) = local::pair();
    let (_service, store) = settings_service(listener);
    let prereleases = Settings {
        prerelease_updates: true,
        ..Settings::default()
    };
    let mut user =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap();
    match user.set_settings(&prereleases, &dsa_host_core::android_api::SETTINGS_WIRE) {
        Err(ClientError::Service { detail, .. }) => {
            assert!(detail.contains("pre-release updates"), "{detail}");
        }
        other => panic!("expected the service to refuse, got {other:?}"),
    }
    assert!(!store.machine().prerelease_updates);
    let mut admin =
        HostApiClient::connect(&mut AsAdmin(connector, "bob", true), "b", WAIT).unwrap();
    let changed = admin
        .set_settings(&prereleases, &dsa_host_core::android_api::SETTINGS_WIRE)
        .unwrap();
    assert!(changed.settings.prerelease_updates);
    assert!(store.machine().prerelease_updates);
    assert!(
        user.settings(&dsa_host_core::android_api::SETTINGS_WIRE)
            .unwrap()
            .settings
            .prerelease_updates
    );
}

/// An Android that keeps the root elevation settings it is given.
#[derive(Default)]
struct RootRecorder {
    given: std::sync::Mutex<Vec<(bool, Vec<dsa_host_core::root_elevation::AppLevel>)>>,
    /// The administrator prompt's answers to letting an app keep root, in order, and the
    /// packages it was shown for.
    keep_root_answers: std::sync::Mutex<Vec<Result<(), String>>>,
    keep_root_asked: std::sync::Mutex<Vec<String>>,
    programs: Option<Arc<dyn dsa_host_core::app_programs::AppPrograms>>,
}

impl RootRecorder {
    fn last(&self) -> Option<(bool, Vec<dsa_host_core::root_elevation::AppLevel>)> {
        self.given.lock().unwrap().last().cloned()
    }
}

impl UserGuest for RootRecorder {
    type Subsystem = dsa_host_core::host_api::Dsa;

    fn guest_part(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    fn state(&self) -> SessionState {
        SessionState::Active
    }

    fn last_reason(&self) -> Option<String> {
        None
    }

    fn start(&self) {}

    fn stop(&self) {}

    fn pointer(&self, _: &PointerEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn key(&self, _: &KeyEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn ime(&self, _: &ImeEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn capture_frame(
        &self,
        _: i32,
        _: u64,
        _: dsa_host_core::screenshot::CaptureAsk,
    ) -> Result<bool, dsa_host_core::tasks::TaskRequestError> {
        Ok(false)
    }

    fn ready_task(&self, _: i32) {}

    fn captured(
        &self,
        _: &dsa_host_core::input::CaptureInput,
    ) -> Result<(), dsa_host_core::tasks::TaskRequestError> {
        Ok(())
    }

    fn share_clipboard(&self, _: bool) {}
}

impl UserAndroid for RootRecorder {
    fn host_clipboard(&self, _: String) {}

    fn watch_clipboard(&self) -> Option<dsa_host_core::queue::Receiver<String>> {
        None
    }
}

impl dsa_host_core::android_api::AndroidUser for RootRecorder {
    fn open_shell(
        &self,
        _: &dsa_host_core::terminal::ShellSpec,
    ) -> Result<dsa_host_core::terminal::ShellLink, String> {
        Err("no shell here".into())
    }
    fn running_boot(&self) -> Option<u64> {
        Some(1)
    }
    fn set_root_elevation_config(
        &self,
        on: bool,
        apps: Vec<dsa_host_core::root_elevation::AppLevel>,
    ) {
        self.given.lock().unwrap().push((on, apps));
    }
    fn approve_keep_root(&self, package: &str) -> Result<(), String> {
        self.keep_root_asked
            .lock()
            .unwrap()
            .push(package.to_string());
        let mut answers = self.keep_root_answers.lock().unwrap();
        if answers.is_empty() {
            Err("the test gave no answer".into())
        } else {
            answers.remove(0)
        }
    }
    fn set_localhost_ports(&self, _choices: dsx_api::guest_ports::Choices) {}
    fn app_programs(&self) -> Option<std::sync::Arc<dyn dsa_host_core::app_programs::AppPrograms>> {
        self.programs.clone()
    }
    fn forget_localhost_ports_by(&self, _forget: dsa_host_core::localhost_ports::ForgetPorts) {}
}

#[test]
fn fr35_a_user_who_is_not_an_administrator_has_one_approve_remember_in_their_session() {
    use dsa_host_core::host_api::{HostApiService, ServiceFacts};
    use dsa_host_core::settings::{MachineSettings, SettingsStore};
    use dsa_protocol::host_api::types::AppRootStatus;
    use std::collections::HashMap;
    use std::sync::Mutex;

    let (listener, connector) = local::pair();
    let store = Arc::new(dsa_host_core::settings::MemorySettings::default());
    store
        .set_machine(MachineSettings::default().with_root_elevation(true))
        .unwrap();
    let made: Arc<Mutex<HashMap<String, Arc<RootRecorder>>>> = Arc::default();
    let androids = {
        let made = Arc::clone(&made);
        Arc::new(PerUser::new(move |user: &str| {
            let android = Arc::new(RootRecorder::default());
            *android.keep_root_answers.lock().unwrap() = vec![
                Err("the computer's administrator refused the root request".into()),
                Ok(()),
            ];
            made.lock()
                .unwrap()
                .insert(user.to_string(), Arc::clone(&android));
            Ok(android as Arc<dyn UserAndroid>)
        }))
    };
    let service = HostApiService::new(androids, "test service")
        .with_android_part::<RootRecorder>()
        .with_settings(store.clone(), ServiceFacts::default());
    let _service = RunningService::start_service(Box::new(listener), service);
    let android_of = |user: &str| made.lock().unwrap().get(user).cloned().unwrap();
    let level_of = |user: &str| {
        store
            .root_apps(user)
            .unwrap()
            .into_iter()
            .find(|app| app.package == "com.example.root")
            .map(|app| app.level)
    };

    // The administrator's prompt refuses: the level stays as it was, and the service says why.
    let mut alice =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap();
    alice.set_app_root("com.example.root", "ask").unwrap();
    let refused = alice.set_app_root("com.example.root", "remember").unwrap();
    assert_eq!(refused.status(), AppRootStatus::NotPermitted);
    assert_eq!(refused.level, "ask");
    assert!(refused.message.contains("refused"), "{}", refused.message);
    assert_eq!(level_of("alice").as_deref(), Some("ask"));

    // An administrator approves in alice's session: the level is hers, set for her Android.
    let approved = alice.set_app_root("com.example.root", "remember").unwrap();
    assert_eq!(approved.status(), AppRootStatus::Success);
    assert_eq!(level_of("alice").as_deref(), Some("remember"));
    assert_eq!(
        *android_of("alice").keep_root_asked.lock().unwrap(),
        vec![
            "com.example.root".to_string(),
            "com.example.root".to_string()
        ]
    );
    // Setting it again asks nobody, and neither do the other levels.
    alice.set_app_root("com.example.root", "remember").unwrap();
    alice.set_app_root("com.example.root", "off").unwrap();
    assert_eq!(android_of("alice").keep_root_asked.lock().unwrap().len(), 2);

    // An administrator sets it without a prompt.
    let mut bob = HostApiClient::connect(&mut AsAdmin(connector, "bob", true), "b", WAIT).unwrap();
    let theirs = bob.set_app_root("com.example.root", "remember").unwrap();
    assert_eq!(theirs.status(), AppRootStatus::Success);
    assert!(android_of("bob").keep_root_asked.lock().unwrap().is_empty());
}

#[test]
fn fr35_the_running_android_is_given_each_change_to_root_elevation() {
    use dsa_host_core::host_api::{HostApiService, ServiceFacts};
    use dsa_host_core::root_elevation::{AppLevel, Level};
    use dsa_host_core::settings::Settings;
    use std::collections::HashMap;
    use std::sync::Mutex;

    let (listener, connector) = local::pair();
    let store = Arc::new(dsa_host_core::settings::MemorySettings::default());
    let made: Arc<Mutex<HashMap<String, Arc<RootRecorder>>>> = Arc::default();
    let androids = {
        let made = Arc::clone(&made);
        Arc::new(PerUser::new(move |user: &str| {
            let android = Arc::new(RootRecorder::default());
            made.lock()
                .unwrap()
                .insert(user.to_string(), Arc::clone(&android));
            Ok(android as Arc<dyn UserAndroid>)
        }))
    };
    let service = HostApiService::new(androids, "test service")
        .with_android_part::<RootRecorder>()
        .with_settings(store.clone(), ServiceFacts::default());
    let _service = RunningService::start_service(Box::new(listener), service);
    let android_of = |user: &str| made.lock().unwrap().get(user).cloned().unwrap();

    // An administrator turns the feature on: their Android is given the switch.
    let mut admin =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "bob", true), "b", WAIT).unwrap();
    admin
        .set_settings(
            &Settings::default().with_android(|android| android.root_elevation = true),
            &dsa_host_core::android_api::SETTINGS_WIRE,
        )
        .unwrap();
    assert_eq!(android_of("bob").last(), Some((true, Vec::new())));

    // A user sets an app to ask: their running Android is given the new level at once.
    let mut alice =
        HostApiClient::connect(&mut AsAdmin(connector.clone(), "alice", false), "a", WAIT).unwrap();
    let result = alice.set_app_root("com.example.root", "ask").unwrap();
    assert_eq!(result.level, "ask");
    let ask = vec![AppLevel {
        package: "com.example.root".into(),
        level: Level::Ask,
    }];
    assert_eq!(android_of("alice").last(), Some((true, ask.clone())));

    // Set back to off, the app is listed as off, so the guest keeps any app that shares its
    // user ID from root too.
    alice.set_app_root("com.example.root", "off").unwrap();
    let off = vec![AppLevel {
        package: "com.example.root".into(),
        level: Level::Off,
    }];
    assert_eq!(android_of("alice").last(), Some((true, off)));
    alice.set_app_root("com.example.root", "ask").unwrap();

    // The administrator turns the feature off: every user's Android is told, not only theirs.
    admin
        .set_settings(
            &Settings::default(),
            &dsa_host_core::android_api::SETTINGS_WIRE,
        )
        .unwrap();
    assert_eq!(android_of("alice").last(), Some((false, ask)));
    assert_eq!(android_of("bob").last(), Some((false, Vec::new())));
}

/// An Android that stays starting, and counts how often its state is read.
#[derive(Default)]
struct StaysStarting {
    reads: std::sync::atomic::AtomicU32,
}

impl UserGuest for StaysStarting {
    type Subsystem = dsa_host_core::host_api::Dsa;

    fn state(&self) -> SessionState {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        SessionState::Starting
    }

    fn last_reason(&self) -> Option<String> {
        None
    }

    fn start(&self) {}

    fn stop(&self) {}

    fn pointer(&self, _: &PointerEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn key(&self, _: &KeyEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn ime(&self, _: &ImeEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn capture_frame(
        &self,
        _: i32,
        _: u64,
        _: dsa_host_core::screenshot::CaptureAsk,
    ) -> Result<bool, dsa_host_core::tasks::TaskRequestError> {
        Ok(false)
    }

    fn ready_task(&self, _: i32) {}

    fn captured(
        &self,
        _: &dsa_host_core::input::CaptureInput,
    ) -> Result<(), dsa_host_core::tasks::TaskRequestError> {
        Ok(())
    }

    fn share_clipboard(&self, _: bool) {}
}

impl UserAndroid for StaysStarting {
    fn host_clipboard(&self, _: String) {}

    fn watch_clipboard(&self) -> Option<dsa_host_core::queue::Receiver<String>> {
        None
    }
}

#[test]
fn nfr3_opening_an_app_waits_on_the_watch_and_asks_nothing_while_android_starts() {
    let android = Arc::new(StaysStarting::default());
    let (listener, mut connector) = local::pair();
    let androids = {
        let android = Arc::clone(&android);
        Arc::new(PerUser::new(move |_: &str| {
            Ok(Arc::clone(&android) as Arc<dyn UserAndroid>)
        }))
    };
    let _service = RunningService::start(Box::new(listener), androids);
    let mut client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();
    let limit = Duration::from_millis(600);
    let started = std::time::Instant::now();
    let waited = client.ensure_running(limit, || watch(&mut connector), |_| {});
    assert!(
        matches!(
            waited,
            Err(dsa_host_core::host_api::ClientError::Transport(
                TransportError::Timeout
            ))
        ),
        "{waited:?}"
    );
    // The command's time limit is the wait's only one.
    assert!(started.elapsed() >= limit);
    // One read for the status, one for the watch as it begins: while nothing changes, nothing
    // asks again.
    let reads = android.reads.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        reads <= 2,
        "the state was read {reads} times while it did not change"
    );
}

/// An Android whose agent answers a request for a memory report a moment later, and which
/// rings for each report as a session does.
#[derive(Default)]
struct Reporting {
    bells: dsa_host_core::queue::Bells,
    reported: std::sync::Mutex<Option<std::time::Instant>>,
    asked: std::sync::atomic::AtomicU32,
    /// Rung after each request for a report is counted.
    asked_bell: dsa_host_core::queue::Bell,
    dozes: std::sync::atomic::AtomicBool,
}

impl Reporting {
    fn report(&self) {
        *self.reported.lock().unwrap() = Some(std::time::Instant::now());
        self.bells.ring();
    }
}

impl UserGuest for Reporting {
    type Subsystem = dsa_host_core::host_api::Dsa;

    fn state(&self) -> SessionState {
        match self.dozes.load(std::sync::atomic::Ordering::SeqCst) {
            true => SessionState::Dozing,
            false => SessionState::Active,
        }
    }

    fn last_reason(&self) -> Option<String> {
        None
    }

    fn start(&self) {}

    fn stop(&self) {}

    fn pointer(&self, _: &PointerEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn key(&self, _: &KeyEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn ime(&self, _: &ImeEvent) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed("no input here".into()))
    }

    fn capture_frame(
        &self,
        _: i32,
        _: u64,
        _: dsa_host_core::screenshot::CaptureAsk,
    ) -> Result<bool, dsa_host_core::tasks::TaskRequestError> {
        Ok(false)
    }

    fn ready_task(&self, _: i32) {}

    fn captured(
        &self,
        _: &dsa_host_core::input::CaptureInput,
    ) -> Result<(), dsa_host_core::tasks::TaskRequestError> {
        Ok(())
    }

    fn share_clipboard(&self, _: bool) {}
}

impl UserAndroid for Reporting {
    fn host_clipboard(&self, _: String) {}

    fn watch_clipboard(&self) -> Option<dsa_host_core::queue::Receiver<String>> {
        None
    }

    fn guest_memory(&self) -> Option<dsa_host_core::memory::GuestMemoryReport> {
        self.reported
            .lock()
            .unwrap()
            .map(|at| dsa_host_core::memory::GuestMemoryReport {
                memory: dsa_host_core::memory::GuestMemory::default(),
                age: at.elapsed(),
            })
    }

    fn request_guest_memory(&self) -> Result<(), TaskRequestError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.asked_bell.ring();
        Ok(())
    }

    fn ring_on_memory_change(&self, bell: &dsa_host_core::queue::Bell) {
        self.bells.add(bell.clone());
    }
}

fn reporting_service(android: &Arc<Reporting>) -> (MemoryLocalConnector, RunningService) {
    let (listener, connector) = local::pair();
    let android = Arc::clone(android);
    let androids = Arc::new(PerUser::new(move |_: &str| {
        Ok(Arc::clone(&android) as Arc<dyn UserAndroid>)
    }));
    (
        connector,
        RunningService::start(Box::new(listener), androids),
    )
}

#[test]
fn nfr3_the_memory_watch_tells_each_change_once_and_nothing_while_none_comes() {
    let android = Arc::new(Reporting::default());
    let (mut connector, _service) = reporting_service(&android);
    let mut watch = HostApiClient::connect(&mut connector, "test", WAIT)
        .unwrap()
        .watch_memory()
        .unwrap();
    let quiet = Duration::from_millis(400);
    // Nothing changes: nothing is said.
    assert!(!watch.next(quiet).unwrap());
    // A report comes: it is said once, and nothing follows it.
    android.report();
    assert!(watch.next(WAIT).unwrap());
    assert!(!watch.next(quiet).unwrap());
    // The client reads it with the last report as it is: the guest is asked for nothing.
    let mut client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();
    let memory = client.last_memory().unwrap();
    assert!(memory.guest.is_some());
    assert_eq!(
        android.asked.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a read of the last report asked the guest for a new one"
    );
}

#[test]
fn nfr1_a_read_of_the_memory_of_an_android_that_dozes_does_not_wake_it() {
    use std::sync::atomic::Ordering;
    let android = Arc::new(Reporting::default());
    let (mut connector, _service) = reporting_service(&android);
    let mut client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();
    android.report();
    android.dozes.store(true, Ordering::SeqCst);
    assert!(client.memory().unwrap().guest.is_some());
    assert_eq!(android.asked.load(Ordering::SeqCst), 0, "it was asked");
}

#[test]
fn nfr3_a_read_of_the_memory_ends_as_the_new_report_comes() {
    let android = Arc::new(Reporting::default());
    let (mut connector, _service) = reporting_service(&android);
    let mut client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();
    let answering = {
        let android = Arc::clone(&android);
        std::thread::spawn(move || {
            // The agent answers once it was asked, a moment later, as a guest takes a moment to
            // read its memory.
            let deadline = std::time::Instant::now() + WAIT;
            let mut seen = 0;
            while android.asked.load(std::sync::atomic::Ordering::SeqCst) == 0
                && std::time::Instant::now() < deadline
            {
                android.asked_bell.wait_until(&mut seen, Some(deadline));
            }
            std::thread::sleep(Duration::from_millis(100));
            android.report();
        })
    };
    let started = std::time::Instant::now();
    let memory = client.memory().unwrap();
    answering.join().unwrap();
    assert!(memory.guest.is_some(), "the new report was not waited for");
    // The service's wait for a report is 3 s; the report's coming ended it.
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the read took {:?}",
        started.elapsed()
    );
}

#[test]
fn nfr3_a_tree_watch_wakes_for_what_rings_it_and_for_nothing_else() {
    use dsa_host_core::host_api::TreeTurn;
    use dsa_host_core::queue::Bell;
    use std::sync::atomic::{AtomicU32, Ordering};
    let (listener, connector) = local::pair();
    let androids = Arc::new(FakeAndroids::default());
    let android = {
        let _ = androids.android("ann");
        androids.of("ann").expect("ann's Android")
    };
    android.start();
    let _service = RunningService::start(Box::new(listener), androids.clone());
    let mut user = As(connector, "ann");
    let stream = HostApiClient::connect(&mut user, "test", WAIT)
        .unwrap()
        .watch_accessibility(9)
        .unwrap();
    let stop = dsa_transport::Stop::new();
    let bell = Bell::new();
    let turns = Arc::new(AtomicU32::new(0));
    // Rung after each turn the watch takes.
    let turned = Bell::new();
    let following = {
        let (stop, bell, turns, turned) = (
            stop.clone(),
            bell.clone(),
            Arc::clone(&turns),
            turned.clone(),
        );
        std::thread::spawn(move || {
            stream.follow(
                &stop,
                &bell,
                || None,
                |_, event| {
                    if event.is_none() {
                        turns.fetch_add(1, Ordering::SeqCst);
                        turned.ring();
                    }
                    TreeTurn::Wait
                },
            )
        })
    };
    let turns_reach = |count: u32| {
        let deadline = std::time::Instant::now() + WAIT;
        let mut seen = 0;
        while turns.load(Ordering::SeqCst) < count && std::time::Instant::now() < deadline {
            turned.wait_until(&mut seen, Some(deadline));
        }
    };
    let quiet = Duration::from_millis(400);
    // Once as it begins, then nothing while nothing rings it.
    turns_reach(1);
    std::thread::sleep(quiet);
    assert_eq!(turns.load(Ordering::SeqCst), 1);
    std::thread::sleep(quiet);
    assert_eq!(turns.load(Ordering::SeqCst), 1, "the watch woke on a timer");
    // An action queued, a screen reader come: one turn for the ring.
    bell.ring();
    turns_reach(2);
    assert_eq!(turns.load(Ordering::SeqCst), 2);
    // The stop ends it at once, whatever it waits for.
    stop.stop();
    assert_eq!(following.join().unwrap().unwrap(), TreeTurn::End);
}

/// What only the fake desktop guest has: who asked its part of the service for something.
#[derive(Default)]
struct DesktopFake {
    asked: std::sync::Mutex<Vec<String>>,
}

/// A fake guest of another kind than Android.
type FakeDesktop = dsa_host_core::host_api_conformance::FakeGuest<DesktopFake>;

/// A guest's own part of the local API that is not Android's: it answers one request every
/// service hands on, and has the caller's guest note who asked.
struct DesktopPart;

impl dsa_host_core::host_api::GuestApi<dyn UserAndroid> for DesktopPart {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn serve_request(
        &self,
        service: &dsa_host_core::host_api::HostApiService,
        connection: Box<dyn Connection>,
        peer: &Peer,
        request: dsa_protocol::host_api::types::Request,
    ) -> Option<(Box<dyn Connection>, dsa_protocol::host_api::types::Response)> {
        use dsa_protocol::host_api::types::{self, response, Response};
        let guest = service.guests().guest(&peer.user).unwrap();
        let fake = guest
            .guest_part()
            .and_then(|part| part.downcast_ref::<FakeDesktop>())
            .expect("the desktop guest hands out its own part");
        fake.asked.lock().unwrap().push(peer.user.clone());
        Some((
            connection,
            Response {
                id: request.id,
                body: Some(response::Body::Done(types::Done {})),
            },
        ))
    }
}

#[test]
fn nfr12_the_service_hands_what_it_does_not_answer_to_any_guests_own_part() {
    use dsa_host_core::host_api::HostApiService;
    use dsa_host_core::host_api_conformance::FakeGuests;
    use dsa_protocol::host_api::types::{self, request, response};
    let (listener, connector) = local::pair();
    let guests = Arc::new(FakeGuests::<DesktopFake>::default());
    let service = HostApiService::new(guests.clone(), "test service").with_guest(DesktopPart);
    assert!(service.guest::<DesktopPart>().is_some());
    let _service = RunningService::start_service(Box::new(listener), service);
    let mut client = HostApiClient::connect(&mut As(connector, "dave"), "test", WAIT).unwrap();
    // A request the service has no answer of its own for reaches the guest's part, with the
    // caller, and its answer comes back on the same connection. The part reaches the caller's
    // guest, and the fake guest carries that kind of guest's own fields.
    let answer = client
        .exchange(request::Body::GetGapps(types::GetGapps {}), WAIT)
        .unwrap();
    assert!(matches!(answer, response::Body::Done(_)));
    assert_eq!(*guests.of("dave").unwrap().asked.lock().unwrap(), ["dave"]);
    // What every guest has is still the service's own.
    assert!(client.status().is_ok());
}

#[test]
fn nfr12_a_service_without_a_guests_own_part_answers_those_requests_as_unknown() {
    use dsa_host_core::host_api::{ClientError, HostApiService};
    use dsa_protocol::host_api::types::{self, request, ErrorCode};
    let (listener, connector) = local::pair();
    let service = HostApiService::new(Arc::new(PlainGuests::default()), "test service");
    let _service = RunningService::start_service(Box::new(listener), service);
    let mut client = HostApiClient::connect(&mut As(connector, "dave"), "test", WAIT).unwrap();
    let refused = client
        .exchange(request::Body::GetGapps(types::GetGapps {}), WAIT)
        .unwrap_err();
    assert!(matches!(
        refused,
        ClientError::Service {
            code: ErrorCode::UnknownRequest,
            ..
        }
    ));
    assert!(client.status().is_ok());
}

/// Programs of apps that write down what is asked of them, in order.
#[derive(Clone, Default)]
struct Shown(Arc<(std::sync::Mutex<Vec<String>>, std::sync::Condvar)>);

impl Shown {
    fn say(&self, what: String) {
        self.0 .0.lock().unwrap().push(what);
        self.0 .1.notify_all();
    }

    /// Waits until as much was said as `all`, which is then compared.
    fn said(&self, all: &[&str]) {
        let said = self.0 .0.lock().unwrap();
        let (said, late) = (self.0 .1)
            .wait_timeout_while(said, WAIT, |said| said.len() < all.len())
            .unwrap();
        assert!(!late.timed_out(), "{said:?}");
        assert_eq!(*said, all);
    }
}

impl dsa_host_core::app_programs::AppPrograms for Shown {
    fn window_described(&self, _: &dsa_host_core::tasks::AppInfo) {}
    fn listed(&self, _: &dsa_host_core::tasks::AppInfo) {}
    fn unlisted_icon(&self, _: &str, _: Vec<u8>) {}
    fn installed_are(&self, _: &[String], _: &[dsa_host_core::app_programs::Unlisted], _: bool) {}
    fn window_program(
        &self,
        _: &str,
    ) -> Result<dsa_host_core::app_programs::WindowProgram, String> {
        self.say("asked".into());
        Ok(Default::default())
    }
    fn window_opens(&self, package: &str) -> Result<dsa_host_core::app_programs::Opening, String> {
        struct Kept(Shown);
        impl Drop for Kept {
            fn drop(&mut self) {
                self.0.say("let go".into());
            }
        }
        if package != "org.example" {
            return Err("no installed app".into());
        }
        self.say(format!("{package} opens"));
        Ok(dsa_host_core::app_programs::Opening {
            program: dsa_host_core::app_programs::WindowProgram {
                program: "Example.exe".into(),
                icon: "one".into(),
            },
            parent: 40,
            why: String::new(),
            kept: Box::new(Kept(self.clone())),
        })
    }
    fn window_runs(&self, package: &str, process: u32) -> Result<bool, String> {
        self.say(format!("{package} is {process}"));
        Ok(process == 41)
    }
    fn shortcuts_followed(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// The handle logd's reader was put in this process by, if it was.
fn handle(given: Option<GivenLogReader>) -> Option<u64> {
    match given {
        None => None,
        Some(GivenLogReader::Handle(handle)) => Some(handle),
        Some(GivenLogReader::Passed(_)) => panic!("expected a handle, and something was passed"),
    }
}

/// Connects as a chosen user from a chosen process, as if the OS had reported both.
struct FromProcess(MemoryLocalConnector, &'static str, u32);

impl Connector for FromProcess {
    fn connect(&mut self, _: Duration) -> Result<Box<dyn Connection>, TransportError> {
        self.0.connect_as_process(
            Peer {
                user: self.1.into(),
                administrator: false,
            },
            self.2,
        )
    }
}

#[test]
fn fr37_the_process_a_window_opens_under_stays_until_the_window_is_said_or_the_asker_goes() {
    use dsa_host_core::host_api::HostApiService;
    let (listener, connector) = local::pair();
    let shown = Shown::default();
    let programs = shown.clone();
    let androids = Arc::new(PerUser::new(move |_: &str| {
        Ok(Arc::new(RootRecorder {
            programs: Some(Arc::new(programs.clone())),
            ..Default::default()
        }) as Arc<dyn UserAndroid>)
    }));
    let service = HostApiService::new(androids, "test service").with_android_part::<RootRecorder>();
    let _service = RunningService::start_service(Box::new(listener), service);
    let client = || HostApiClient::connect(&mut As(connector.clone(), "alice"), "a", WAIT).unwrap();

    let mut asker = client();
    let none = asker.open_app_window("org.none").unwrap();
    assert_eq!(
        (&*none.program, &*none.why, none.parent),
        ("", "no installed app", 0)
    );
    let opened = asker.open_app_window("org.example").unwrap();
    assert_eq!((&*opened.program, opened.parent), ("Example.exe", 40));
    // The window's process is there before the one above it may go.
    assert!(asker.join_app("org.example", 41).unwrap());
    let so_far = ["org.example opens", "org.example is 41", "let go"];
    shown.said(&so_far);
    // The connection goes on, and a window that the user opened is said on any.
    assert!(!asker.join_app("org.example", 42).unwrap());
    // Who goes away while a window opens lets go too.
    asker.open_app_window("org.example").unwrap();
    drop(asker);
    let all = [
        &so_far[..],
        &["org.example is 42", "org.example opens", "let go"],
    ]
    .concat();
    shown.said(&all);
}

#[test]
fn pr1_the_local_api_gives_a_user_only_their_own_androids_log_reader() {
    use dsa_host_core::host_api::ClientError;
    use dsa_protocol::host_api::types::ErrorCode;
    let (listener, connector) = local::pair();
    let androids = Arc::new(FakeAndroids::default());
    // Stands in for the host's side: it records whose connection it was asked to open and into
    // which process, and names the handle after them.
    let asked = Arc::new(std::sync::Mutex::new(Vec::<(String, String, u32)>::new()));
    let readers: dsa_host_core::host_api::LogReaders = {
        let asked = asked.clone();
        Arc::new(move |vm_id: &str, user: &str, process: Option<u32>| {
            // As on Windows, the connection goes only into a process the system named.
            let process = process.ok_or("no process was named")?;
            asked
                .lock()
                .unwrap()
                .push((vm_id.to_owned(), user.to_owned(), process));
            Ok(Some(LogReader::Put(u64::from(process) * 4)))
        })
    };
    let service = dsa_host_core::android_api::service(androids.clone(), "test service")
        .with_log_readers(readers);
    let _service = RunningService::start_service(Box::new(listener), service);

    let mut alice =
        HostApiClient::connect(&mut FromProcess(connector.clone(), "alice", 11), "a", WAIT)
            .unwrap();
    let mut bob =
        HostApiClient::connect(&mut FromProcess(connector.clone(), "bob", 22), "b", WAIT).unwrap();

    // An Android that does not run has no logd to reach: nothing is opened, and the caller
    // reads through the service.
    assert_eq!(handle(alice.open_log_reader().unwrap()), None);
    assert!(asked.lock().unwrap().is_empty());

    alice.start().unwrap();
    assert_eq!(handle(alice.open_log_reader().unwrap()), Some(44));
    // Bob's Android does not run, so alice's running one is not opened for him.
    assert_eq!(handle(bob.open_log_reader().unwrap()), None);
    bob.start().unwrap();
    assert_eq!(handle(bob.open_log_reader().unwrap()), Some(88));
    // Each connection went to its caller's own Android, as its caller, into its caller's
    // process; nothing a message says chooses any of the three.
    assert_eq!(
        *asked.lock().unwrap(),
        [
            ("fake-vm-id-1234".to_owned(), "alice".to_owned(), 11),
            ("fake-vm-id-1234".to_owned(), "bob".to_owned(), 22),
        ]
    );

    // A connection whose process the operating system does not name is given nothing.
    let mut unnamed = HostApiClient::connect(&mut As(connector, "alice"), "a", WAIT).unwrap();
    match unnamed.open_log_reader() {
        Err(ClientError::Service { code, .. }) => assert_eq!(code, ErrorCode::Unavailable),
        other => panic!("expected the service to refuse, got {other:?}"),
    }
    assert_eq!(asked.lock().unwrap().len(), 2);
}

#[test]
fn pr1_without_a_way_to_hand_logd_over_the_log_comes_through_the_service() {
    let (listener, connector) = local::pair();
    let androids = Arc::new(FakeAndroids::default());
    let _service = RunningService::start(Box::new(listener), androids);
    let mut alice =
        HostApiClient::connect(&mut FromProcess(connector, "alice", 11), "a", WAIT).unwrap();
    alice.start().unwrap();
    assert_eq!(handle(alice.open_log_reader().unwrap()), None);
}
