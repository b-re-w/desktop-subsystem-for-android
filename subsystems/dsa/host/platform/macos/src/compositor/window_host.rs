//! An app's window host on macOS: the process that owns the app's task windows.
//!
//! Each Android app's bundle in `~/Applications/DSA Apps` runs a copy of this program, so
//! the Dock shows the app as itself, with its own icon, apart from every other app. The
//! window host connects to the window manager over a Unix socket and is told which windows
//! to show; each task's frames arrive in an `IOSurface` the window manager writes, handed
//! over as a Mach port ([`super::surface_port`]), and are shown from it on the GPU. The
//! windows' input goes straight to the service's local API.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dsa_host_core::accessibility::GuestRole;
use dsa_host_core::compositor::boot_splash::{WindowWaitEnd, WindowWatch};
use dsa_host_core::compositor::starting_note::{self, Choice};
use dsa_host_core::compositor::window_tasks::WindowTasks;
use dsa_host_core::drag::{DragOffer, DragOut};
use dsa_host_core::files::{FileAction, FileTransfer};
use dsa_host_core::host_api::{GiveUp, HostApiClient};
use dsa_host_core::input::InputEvent;
use dsa_host_core::input_relay::InputRelay;
use dsa_host_core::key_map_follow::KeyMapFeed;
use dsa_host_core::service_trees::ServiceTaskTrees;
use dsa_host_unix::socket::UnixLocalConnector;
use dsa_protocol::window_host::types::Attach;
use dsa_transport::Connector;
use dsx_window::program_names::names;
use dsx_window::records::AppPlaces;
use objc2::msg_send;
use objc2::runtime::AnyObject;

use crate::objc::{class, string_of};
use crate::shell::app_stubs::{PACKAGE_KEY, SHORTCUT_KEY};

pub use dsx_window::compositor::window_host::{
    run_window_host, AskDrags, HostGuest, MacHostRun, ServeInput, StartDrag, CONNECT_TIMEOUT,
};

/// The build named in the handshake.
pub const BUILD: &str = concat!("dsa-app-window ", env!("CARGO_PKG_VERSION"));
/// How long input waits before it tries the service again after it could not reach it.
const INPUT_RETRY: Duration = Duration::from_secs(2);

/// The window manager's socket for a user whose DSA folder is `support`.
pub fn window_manager_socket(support: &Path) -> PathBuf {
    support.join("window-manager.sock")
}

/// The local API's socket for a user whose DSA folder is `support`.
pub fn host_api_socket(support: &Path) -> PathBuf {
    support.join("host.sock")
}

/// The user's DSA folder: `~/Library/Application Support/DSA`.
pub fn support_folder() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support/DSA"))
}

/// The package this program shows: the `--package` argument, else the `DSAPackage` key of
/// the bundle it runs from.
pub fn package_of(args: &[String]) -> Option<String> {
    if let Some(named) = dsa_host_core::compositor::window_hosts::package_argument(args) {
        return named;
    }
    unsafe {
        let bundle: *mut AnyObject = msg_send![class(c"NSBundle").ok()?, mainBundle];
        let value: *mut AnyObject = msg_send![
            bundle,
            objectForInfoDictionaryKey: &*crate::objc::ns_string(PACKAGE_KEY)
        ];
        let package = string_of(value);
        (!package.is_empty()).then_some(package)
    }
}

/// The shortcut this program starts: the `--shortcut` argument, which starts one of the
/// app's shortcuts in its window. `None` starts the app.
pub fn shortcut_argument(args: &[String]) -> Option<String> {
    let at = args.iter().position(|a| a == "--shortcut")?;
    args.get(at + 1)
        .filter(|id| dsa_host_core::tasks::is_valid_shortcut_id(id))
        .cloned()
}

/// The shortcut the bundle this program runs from starts, when it is the bundle of a pinned
/// shortcut on the Desktop (its `DSAShortcut` key).
pub fn pinned_shortcut() -> Option<String> {
    unsafe {
        let bundle: *mut AnyObject = msg_send![class(c"NSBundle").ok()?, mainBundle];
        let value: *mut AnyObject = msg_send![
            bundle,
            objectForInfoDictionaryKey: &*crate::objc::ns_string(SHORTCUT_KEY)
        ];
        let id = string_of(value);
        (!id.is_empty()).then_some(id)
    }
}

/// A pinned shortcut's bundle opened from the Desktop: starts Android when it is off, then
/// the shortcut `id` of `package`, whose task opens in the app's own window host; this
/// program shows nothing and ends.
pub fn start_pinned(host_api: &Path, package: &str, id: &str) -> Result<(), String> {
    let mut connector = UnixLocalConnector {
        path: host_api.to_path_buf(),
    };
    let mut client = HostApiClient::connect(&mut connector, BUILD, CONNECT_TIMEOUT)
        .map_err(|e| format!("the DSA service is not running: {e}"))?;
    let watch = || HostApiClient::connect(&mut connector, BUILD, CONNECT_TIMEOUT)?.watch_status();
    client
        .ensure_running(Duration::from_secs(120), watch, |_| {})
        .map_err(|e| format!("Android did not start: {e}"))?;
    client
        .launch_shortcut(package, id)
        .map_err(|e| e.to_string())
}

/// The build the window host names itself by when it watches and saves the key maps.
const KEY_MAP_BUILD: &str = "dsa-app-window key map";

/// Sends the windows' input to the service until every sender is gone. Each event names the
/// window it was made in, and goes to the task that window shows now, as `tasks` says: another
/// task once one took the window over after a GPU reset.
fn serve_input(mut connector: impl Connector, events: Receiver<InputEvent>, tasks: WindowTasks) {
    let mut relay = InputRelay::new(INPUT_RETRY);
    while let Ok(event) = events.recv() {
        let event = tasks.input(event);
        let connect = || {
            HostApiClient::connect(&mut connector, BUILD, CONNECT_TIMEOUT)
                .and_then(|client| client.stream_input())
                .map_err(|error| error.to_string())
        };
        if let Some(error) = relay.send(&event, Instant::now(), connect) {
            names().log(&format!("input cannot reach Android: {error}"));
        }
    }
}

/// For each press that left a window (`left`, by the window's ID), asks the service through a
/// connection from `connect` whether the app drags something out, about the task the window
/// shows now, as `tasks` says. An offer goes to `offered` with the window's ID and the
/// connection that reads it.
fn ask_drags(
    mut connect: impl FnMut() -> Box<dyn Connector>,
    left: Receiver<DragOut>,
    tasks: WindowTasks,
    offered: impl Fn(i32, DragOffer, HostApiClient),
) {
    for out in left {
        let window = out.task_id;
        let out = tasks.drag_out(out);
        let mut connector = connect();
        let asked = HostApiClient::connect(&mut *connector, BUILD, CONNECT_TIMEOUT)
            .and_then(|mut client| client.drag_out(out).map(|offer| (offer, client)));
        match asked {
            Ok((Some(offer), client)) => offered(window, offer, client),
            Ok((None, _)) => {}
            Err(why) => eprintln!(
                "dsa-app-window: a drag out of task {} did not start: {why}",
                out.task_id
            ),
        }
    }
}

/// What the window host runs with.
pub struct HostSetup {
    pub package: String,
    pub window_manager: PathBuf,
    pub host_api: PathBuf,
    /// The user started the program (from Launchpad or the Dock), not the window manager.
    pub launch: bool,
    /// With `launch`, the app's shortcut to start rather than the app.
    pub shortcut: Option<String>,
    /// Where what is remembered of each app's last window is kept, the folder the window
    /// manager reads it from.
    pub records: Option<PathBuf>,
}

/// Wakes the main thread's [`super::starting_splash::wait_for_event`] when dropped: at the end
/// of the thread that waits for Android, also when it panics.
struct WakeMainOnDrop;

impl Drop for WakeMainOnDrop {
    fn drop(&mut self) {
        super::starting_splash::wake();
    }
}

/// Before a launch the user made reaches the window manager: Android cannot finish booting
/// without the window manager's renderer, so the window manager must be listening first; then
/// a stopped Android is started and waited for, so the launch reaches a running Android and
/// the app's window opens once it is ready. False when the user gave it up meanwhile.
fn prepare_launch(setup: &HostSetup) -> Result<bool, String> {
    dsa_transport::socket_path::connect(&setup.window_manager)
        .map_err(|e| format!("the window manager is not running: {e}"))?;
    let mut api = UnixLocalConnector {
        path: setup.host_api.clone(),
    };
    // The wait runs on a thread of its own, so the main thread keeps the starting window
    // (the boot animation) responsive while Android starts. The main thread sleeps until an
    // event comes; the waiting thread wakes it when it has to show the window and when it has
    // finished, panicked or not.
    let (waiting_tx, waiting_rx) = channel::<Option<dsx_process::getting::Getting>>();
    let (done_tx, done_rx) = channel::<Result<(), String>>();
    let gives_up = GiveUp::default();
    let given = gives_up.clone();
    let worker = std::thread::Builder::new()
        .name("dsa-app-window-starting".into())
        .spawn(move || {
            // Declared after the wake, so it is let go first: woken by a panic, the main thread
            // finds the outcome's channel closed.
            let _wake = WakeMainOnDrop;
            let done = done_tx;
            let outcome = dsa_host_core::host_api::ensure_android_for_app(
                &mut api,
                BUILD,
                dsa_host_core::host_api::APP_START_ANDROID,
                &given,
                |getting| {
                    let _ = waiting_tx.send(getting);
                    super::starting_splash::wake();
                },
            );
            let _ = done.send(outcome);
        })
        .map_err(|e| format!("could not wait for Android: {e}"))?;
    let mut shown = false;
    let outcome = loop {
        while let Ok(getting) = waiting_rx.try_recv() {
            if !std::mem::replace(&mut shown, true) {
                eprintln!("dsa-app-window: starting Android for {}", setup.package);
                super::starting_splash::show(chooses(&setup.host_api, &gives_up));
            }
            super::starting_splash::tell(getting);
        }
        match done_rx.try_recv() {
            Ok(outcome) => break outcome,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                break Err("waiting for Android failed".into())
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        super::starting_splash::wait_for_event();
    };
    let _ = worker.join();
    match &outcome {
        Err(_) => super::starting_splash::dismiss(),
        Ok(()) if shown => dismiss_when_held_up(setup),
        Ok(()) => {}
    }
    match gives_up.is_given() && outcome.is_err() {
        true => Ok(false),
        false => outcome.map(|()| true),
    }
}

/// Has the starting window go once the user is told that the app waits for the internet. Watched
/// from now on, which is before the app is asked for.
fn dismiss_when_held_up(setup: &HostSetup) {
    let mut api = UnixLocalConnector {
        path: setup.host_api.clone(),
    };
    let watched = WindowWatch::of(&mut api, BUILD, &setup.package).map_err(|why| why.to_string());
    let begun = watched.and_then(|watch| {
        std::thread::Builder::new()
            .name("dsa-app-window-held-up".into())
            .spawn(move || {
                if watch.until_over() == WindowWaitEnd::HeldUp {
                    crate::objc::on_main(super::starting_splash::dismiss);
                }
            })
            .map_err(|why| why.to_string())
    });
    if let Err(why) = begun {
        eprintln!(
            "dsa-app-window: the starting window of {} stays until its window opens: {why}",
            setup.package
        );
    }
}

/// Does what the user chose in the starting window.
fn chooses(host_api: &Path, gives_up: &GiveUp) -> impl Fn(Choice) + 'static {
    let (path, gives_up) = (host_api.to_path_buf(), gives_up.clone());
    move |choice| {
        let path = path.clone();
        let connect = move || Box::new(UnixLocalConnector { path }) as Box<dyn Connector>;
        let log = |line: &str| eprintln!("dsa-app-window: {line}");
        starting_note::answer(choice, &gives_up, connect, BUILD, log);
    }
}

/// Runs the window host until the window manager lets it go. Must be called on the main
/// thread; it runs the application's run loop.
pub fn run(setup: HostSetup) -> Result<(), String> {
    if !crate::objc::is_main_thread() {
        return Err("the window host must run on the main thread".into());
    }
    if setup.launch && !prepare_launch(&setup)? {
        return Ok(());
    }
    // The windows' input goes to the service's local API.
    let input_api = setup.host_api.clone();
    let serve: ServeInput = Box::new(move |events, tasks| {
        serve_input(UnixLocalConnector { path: input_api }, events, tasks)
    });
    // Files dropped on a window are opened in the app through the local API.
    let open_with = setup.host_api.clone();
    let package = setup.package.clone();
    let open_files: Box<dyn FnOnce(Receiver<PathBuf>) + Send> = Box::new(move |dropped| {
        for path in dropped {
            let mut connector = UnixLocalConnector {
                path: open_with.clone(),
            };
            // Dropped on the app's window: shared with that app, as on every host.
            let opened = FileTransfer::read(&path, FileAction::Send).and_then(|mut file| {
                file.package = package.clone();
                HostApiClient::connect(&mut connector, BUILD, CONNECT_TIMEOUT)
                    .and_then(|client| client.open_file(&file))
                    .map_err(|e| e.to_string())
            });
            if let Err(why) = opened {
                eprintln!("dsa-app-window: {} did not open: {why}", path.display());
            }
        }
    });
    // A press that leaves a window asks the local API whether the app drags out of it.
    let ask_with = setup.host_api.clone();
    let drags: AskDrags = Box::new(move |left, tasks, start| {
        ask_drags(
            move || {
                Box::new(UnixLocalConnector {
                    path: ask_with.clone(),
                }) as Box<dyn Connector>
            },
            left,
            tasks,
            move |window, offer, client| start(window, offer, Box::new(client)),
        )
    });
    // The app's keyboard to touch maps, whose touches go out with the windows' input. The maps
    // are watched on the service's local API, and again when its socket appears in its folder.
    let key_maps = {
        let host_api = setup.host_api.clone();
        let connect: dsa_host_core::key_map_follow::Connect =
            Arc::new(move || -> Box<dyn Connector> {
                Box::new(UnixLocalConnector {
                    path: host_api.clone(),
                })
            });
        Box::new(dsa_host_core::key_map_follow::ServiceFeed {
            connect,
            service: dsa_host_core::key_map_follow::ServiceKeyMaps {
                build: KEY_MAP_BUILD,
            },
            starts: Box::new(dsa_host_unix::socket_starts::SocketStarts::new(
                setup.host_api.clone(),
            )),
        }) as Box<dyn KeyMapFeed>
    };
    // The controllers are heard in this window host too, on the main queue as GameController
    // says they change: the key window's map works the controls bound to them. They reach
    // Android through the window manager, as before.
    let listen_to_pads: Box<dyn FnOnce()> = Box::new(|| {
        let (signals, _) = dsa_host_core::gamepads::pad_signals();
        let changes = Mutex::new(dsa_host_core::gamepads::PadChanges::default());
        crate::devices::gamepads::start(signals.with_listener(Arc::new(move |pads: &[_]| {
            let changed = changes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .changed(pads);
            for (pad_input, connected) in changed {
                super::key_map::pad(pad_input, connected);
            }
        })));
    });
    // What an accessibility client reads of the windows: the tasks' trees from the service,
    // waited for as the key maps are.
    let trees = {
        let (dialled, awaited) = (setup.host_api.clone(), setup.host_api.clone());
        Arc::new(ServiceTaskTrees::new(
            Arc::new(move || {
                Box::new(UnixLocalConnector {
                    path: dialled.clone(),
                })
            }),
            Arc::new(move || {
                Box::new(dsa_host_unix::socket_starts::SocketStarts::new(
                    awaited.clone(),
                ))
            }),
        ))
    };
    let records = setup.records.clone().map(|dir| {
        Arc::new(dsa_host_core::compositor::window_monitor::places_in(dir)) as Arc<dyn AppPlaces>
    });
    run_window_host(MacHostRun {
        connector: Box::new(UnixLocalConnector {
            path: setup.window_manager.clone(),
        }),
        attach: Attach {
            package_name: setup.package.clone(),
            process_id: std::process::id(),
            launch: setup.launch,
            shortcut_id: setup.shortcut.clone().unwrap_or_default(),
        },
        build: BUILD,
        surface_service: crate::launchd::WM_LABEL,
        guest: HostGuest {
            model: &dsa_host_core::DISPLAY_MODEL,
            name: dsa_host_core::IDENTITY.guest,
            // The window shown while Android started fades out over the first task window,
            // in the same turn of the main thread that put it on screen.
            window_opened: super::starting_splash::dismiss,
            guest_model: &dsa_host_core::GUEST_MODEL,
            product_icon: include_bytes!("../../packaging/icon/DSA.icns"),
        },
        records,
        serve_input: serve,
        open_files,
        ask_drags: drags,
        key_maps: Some(key_maps),
        key_map_model: &dsa_host_core::key_map::KEY_MAPS,
        listen_to_pads,
        trees,
        node_role: GuestRole::role,
        dock_shortcuts: Box::new(super::dock_menu::ServiceShortcuts {
            package: setup.package.clone(),
            host_api: setup.host_api.clone(),
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::super::title_bar::back_keys;
    use super::*;
    use dsa_host_core::android_api::conformance::{FakeAndroid, FakeAndroids, RunningService};
    use dsa_host_core::compositor::window_hosts::ToHost;
    use dsa_host_core::host_api::{UserAndroids, UserGuest};
    use dsa_host_core::input::{PointerAction, PointerEvent, PointerTool};
    use dsa_transport::local::{self, MemoryLocalConnector, Peer};
    use dsa_transport::{Connection, TransportError};

    const USER: &str = "test-user";

    /// Connects to the in-memory local API as [`USER`].
    struct AsUser(MemoryLocalConnector);

    impl Connector for AsUser {
        fn connect(&mut self, _: Duration) -> Result<Box<dyn Connection>, TransportError> {
            self.0.connect_as(Peer {
                user: USER.into(),
                administrator: false,
            })
        }
    }

    /// The in-memory service with the user's fake Android running.
    fn service() -> (RunningService, MemoryLocalConnector, Arc<FakeAndroid>) {
        let (listener, connector) = local::pair();
        let androids = Arc::new(FakeAndroids::default());
        let _ = androids.android(USER);
        let android = androids.of(USER).expect("the user's Android");
        android.start();
        let service = RunningService::start(Box::new(listener), androids);
        (service, connector, android)
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// After a GPU reset the app's new task 14 took over the window opened for task 9.
    fn taken_over() -> WindowTasks {
        let tasks = WindowTasks::new();
        tasks.follow(&ToHost::ShownTask {
            task_id: 9,
            shown_task_id: 14,
        });
        tasks
    }

    #[test]
    fn nfr5_input_in_a_window_taken_over_after_a_gpu_reset_reaches_the_new_task() {
        let (_service, connector, android) = service();
        let (events, received) = channel();
        let tasks = taken_over();
        let thread = std::thread::spawn(move || serve_input(AsUser(connector), received, tasks));
        let tap = PointerEvent::new(9, PointerAction::Down, PointerTool::Touch, (5.0, 6.0));
        events.send(InputEvent::Pointer(tap)).unwrap();
        for key in back_keys(9, 1234) {
            events.send(InputEvent::Key(key)).unwrap();
        }
        events
            .send(InputEvent::Ime(dsa_host_core::ime::ImeEvent::Commit {
                task_id: 9,
                text: "a".into(),
            }))
            .unwrap();
        wait_until("the input to reach Android", || {
            android.pointers.lock().unwrap().len() == 1
                && android.keys.lock().unwrap().len() == 2
                && android.text.lock().unwrap().len() == 1
        });
        assert_eq!(android.pointers.lock().unwrap()[0].task_id, 14);
        assert!(android
            .keys
            .lock()
            .unwrap()
            .iter()
            .all(|key| key.task_id == 14));
        assert_eq!(android.text.lock().unwrap()[0].task_id(), 14);
        drop(events);
        thread.join().unwrap();
    }

    #[test]
    fn nfr5_a_drag_out_of_a_window_taken_over_after_a_gpu_reset_asks_the_new_task() {
        // The fake Android has something to drag out of task 7 only.
        let (_service, connector, _android) = service();
        let tasks = WindowTasks::new();
        tasks.follow(&ToHost::ShownTask {
            task_id: 3,
            shown_task_id: 7,
        });
        let (drags, left) = channel();
        drags
            .send(DragOut {
                task_id: 3,
                x: 1.0,
                y: 2.0,
                tool: dsa_protocol::control::PointerTool::Mouse as i32,
                pointer_id: 0,
            })
            .unwrap();
        drop(drags);
        let offers: Arc<Mutex<Vec<(i32, usize)>>> = Arc::default();
        let seen = Arc::clone(&offers);
        ask_drags(
            move || Box::new(AsUser(connector.clone())) as Box<dyn Connector>,
            left,
            tasks,
            move |window, offer, _| seen.lock().unwrap().push((window, offer.items.len())),
        );
        // Asked of task 7, and offered to the window the press left, by its own ID.
        assert_eq!(*offers.lock().unwrap(), vec![(3, 2)]);
    }
}
