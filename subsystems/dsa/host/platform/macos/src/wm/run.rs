//! Running the window manager: the renderer, the graphics streams, the window hosts, the
//! service's task watch, and the manager loop that ties them together.
//!
//! Each connection to the service runs on a thread of its own and reconnects when the
//! service restarts. A broken stream, a dead guest, a window host that misbehaves or a
//! missing renderer is reported and waited out; none of it ends the window manager.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use dsa_host_core::android_presence::{follow_in_background as follow_presence, SharedPresence};
use dsa_host_core::app_windows::AppWindows;
use dsa_host_core::compositor::frame_stall::{restart_in_background, Stall, StallNotice};
use dsa_host_core::compositor::resize_queue::{DrawnFrames, ResizeQueue};
use dsa_host_core::compositor::task_watch::{follow_tasks, next_batch, send_request, TaskFeed};
use dsa_host_core::compositor::window_manager::{Manager, ManagerEvent};
use dsa_host_core::compositor::window_monitor::places_in;
use dsa_host_core::compositor::GraphicsStreamKind;
use dsa_host_core::guest_display::{display_for_area, display_or_smallest};
use dsa_host_core::host_api::HostApiClient;
use dsa_host_core::notifications::Notification;
use dsa_host_core::renderer::{spawn_supervisor_for, RendererHandler};
use dsa_host_core::tasks::{AppInfo, PinShortcutRequest, TaskRequest};
use dsa_host_unix::renderer_launch::{CurrentFds, UnixLauncher};
use dsa_host_unix::socket::UnixLocalConnector;
use dsa_transport::{Closer, Stop};

use super::covers::Covers;
use super::hosts::{self, connect, HostLink, BUILD};
use super::launch::{installed_window_host, AppLauncher};
use super::log;
use super::manager::{run_loop, MacPlatform, ManagerSide};
use super::present::Presenter;
use super::settings_links::app_page_url;
use crate::compositor::surface_port::SurfacePorts;
use crate::compositor::window_host::{support_folder, window_manager_socket};
use crate::gfx::client::RendererClient;
use crate::host_config::{user_folders, user_root_in, MacHostConfig, UserFolders};
use crate::launchd::WM_LABEL;
use crate::service::relay_socket;
use crate::shell::app_stubs;

/// Where the window manager finds what it serves.
pub struct Places {
    /// The window hosts' socket.
    pub window_manager: PathBuf,
    /// The service's local API.
    pub host_api: PathBuf,
    /// The user's DSA folder, which holds the relay sockets.
    pub user: UserFolders,
    /// `~/Applications/DSA Apps`.
    pub apps: PathBuf,
}

impl Places {
    /// The places for the user whose home is `home`, as the agent's configuration names them.
    pub fn for_home(home: &Path) -> Places {
        let config = MacHostConfig::find(home).and_then(|path| match MacHostConfig::read(&path) {
            Ok(config) => Some(config),
            Err(why) => {
                log(&format!("{why}; using the default folders"));
                None
            }
        });
        let user = user_folders(config.as_ref(), home);
        let host_api = match &config {
            Some(config) => config.socket(&user),
            None => user.socket(),
        };
        let support = support_folder().unwrap_or_else(|| user_root_in(home));
        Places {
            window_manager: window_manager_socket(&support),
            host_api,
            user,
            apps: app_stubs::default_folder(home),
        }
    }
}

/// DSA.app's `Frameworks` folder, which holds the Vulkan loader and MoltenVK the renderer runs
/// on, when this program is in the bundle.
pub fn bundled_frameworks() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let frameworks = crate::app_layout::app_contents(&exe)?.join("Frameworks");
    frameworks.is_dir().then_some(frameworks)
}

/// The graphics renderer program (`dsa-gfx`): in DSA.app's `Contents/MacOS`, which this
/// program finds from its own helper bundle, else beside this program (a development build).
pub fn renderer_program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let program =
        crate::app_layout::programs_dir(&exe)?.join(dsa_host_core::renderer::RENDERER_PROGRAM);
    program.is_file().then_some(program)
}

/// The Vulkan driver description (MoltenVK's) DSA.app carries beside the renderer, for the
/// Vulkan loader to find, when this program is in the bundle.
pub fn bundled_vulkan_driver() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let contents = crate::app_layout::app_contents(&exe)?;
    let driver = contents.join("Resources/vulkan/icd.d/MoltenVK_icd.json");
    driver.is_file().then_some(driver)
}

/// What the manager's events are on a Mac: each window host's connection is its link.
pub type Event = ManagerEvent<Arc<HostLink>, AppInfo, PinShortcutRequest>;

/// The build the widgets' watch names itself by to the service.
const WIDGETS_BUILD: &str = "dsa-wm widgets";

/// What wakes the window manager's loop on a Mac.
pub type Wake = hosts::Wake<AppInfo, PinShortcutRequest>;

/// Wakes the loop, once while the loop has not taken the last wake of its kind.
type Wakes = super::manager::Wakes<AppInfo, PinShortcutRequest>;

/// What DSA adds to the window manager on a Mac: the apps' bundles, the settings app, the
/// notifications and the renderer.
struct DsaSide {
    launcher: Arc<AppLauncher>,
    /// Held while the app bundles are being brought up to date.
    syncing: Arc<Mutex<()>>,
    /// Where the apps' requests to pin a shortcut go to be asked about.
    pins: super::notifications::Pins,
    /// The service's local API, which restarts Android when its graphics did not recover.
    host_api: PathBuf,
    /// DSA's own news for the Notification Center.
    news: super::notifications::News,
    /// The renderer, which says when it made its GPU device again.
    client: Arc<RendererClient>,
}

impl ManagerSide<AppInfo, PinShortcutRequest> for DsaSide {
    fn start_host(&mut self, package: &str, app: Option<&AppInfo>) -> Result<(), String> {
        self.launcher.start(package, app)
    }

    fn installed(&mut self, apps: &[AppInfo]) {
        // Making the bundles converts every icon, which is not done on the manager's thread.
        let (launcher, syncing, apps) = (
            Arc::clone(&self.launcher),
            Arc::clone(&self.syncing),
            apps.to_vec(),
        );
        let _ = thread::Builder::new()
            .name("dsa-wm-app-bundles".into())
            .spawn(move || {
                let _held = syncing.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(why) = launcher.sync(&apps) {
                    log(&why);
                }
            });
    }

    fn pin_requested(&mut self, request: &PinShortcutRequest) -> Result<(), TaskRequest> {
        self.pins
            .send(request.clone())
            .map_err(|_| TaskRequest::AnswerPinShortcut {
                request_id: request.request_id,
                accepted: false,
            })
    }

    fn app_page_url(&self, package: &str) -> Option<String> {
        app_page_url(package)
    }

    /// It changes the moment the renderer finds its device lost or makes it again, and the
    /// renderer's word wakes the manager.
    fn renderer_generation(&mut self) -> u64 {
        self.client.device_changes()
    }

    fn recover(&mut self, stall: &Stall, packages: Vec<String>) {
        let notice = stall.notice().notification(crate::ui_language::current());
        if self.news.send(notice).is_err() {
            log("the notifications have ended; the user is not told that Android restarts");
        }
        if !stall.restart {
            return;
        }
        let connector = UnixLocalConnector {
            path: self.host_api.clone(),
        };
        let told: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|line: &str| log(line));
        if let Err(why) = restart_in_background(
            Box::new(connector),
            format!("{BUILD} restart after a GPU reset"),
            packages,
            told,
        ) {
            log(&format!("could not start restarting Android: {why}"));
        }
    }
}

/// Follows the guest's tasks, reconnecting whenever the watch ends or the service starts
/// listening again (its socket appearing), until `stop` comes.
fn watch_tasks(host_api: PathBuf, events: Sender<Wake>, stop: Stop) {
    let _ = thread::Builder::new()
        .name("dsa-wm-tasks".into())
        .spawn(move || {
            follow_tasks(
                || {
                    connect(&host_api).and_then(|client| {
                        client
                            .watch_tasks_as_window_manager()
                            .map_err(|e| e.to_string())
                    })
                },
                |feed| {
                    events
                        .send(Wake::Manager(match feed {
                            TaskFeed::Sync(tasks) => ManagerEvent::Sync(tasks),
                            TaskFeed::Task(event) => ManagerEvent::Task(event),
                            TaskFeed::Lost => ManagerEvent::Lost,
                        }))
                        .is_ok()
                },
                &stop,
                &mut dsa_host_unix::socket_starts::SocketStarts::new(host_api.clone()),
                &log,
            );
        });
}

/// The user's window settings for each app, with the full screen choices every app without
/// its own follows, as the service has them.
fn app_windows(host_api: &Path) -> Result<AppWindows, String> {
    let mut client = connect(host_api)?;
    client.app_windows().map_err(|e| e.to_string())
}

/// Sends the manager's requests to the guest. A request to end a task that does not get
/// through opens the task's window again.
fn serve_requests(
    host_api: PathBuf,
    requests: dsa_host_core::queue::Receiver<TaskRequest>,
    events: Sender<Wake>,
    drawn: DrawnFrames,
) {
    let _ = thread::Builder::new()
        .name("dsa-wm-requests".into())
        .spawn(move || {
            let mut client: Option<HostApiClient> = None;
            // The frame a held size waits for wakes this thread; with none held, the next
            // request is waited for.
            let mut queue = ResizeQueue::new(drawn).woken_through(&requests);
            while let Some(incoming) = next_batch(&requests, queue.patience_left(Instant::now())) {
                for request in queue.step(incoming, Instant::now()) {
                    let result = send_request(&mut client, &request, || connect(&host_api));
                    if let Err(why) = result {
                        log(&format!(
                            "{} did not reach Android: {why}",
                            request.describe(dsa_host_core::IDENTITY.guest)
                        ));
                        if let TaskRequest::Close { task_id } = request {
                            let _ = events.send(Wake::Manager(ManagerEvent::CloseFailed(task_id)));
                        }
                    }
                }
            }
        });
}

/// Runs the window manager until `stop` is set, on the main thread: the widgets placed on the
/// desktop are AppKit panels, which the main thread runs ([`super::widgets`]), and the rest
/// runs on a thread of its own.
pub fn run(places: Places, stop: Stop) -> Result<(), String> {
    // One window manager per user: a second one leaves the first in charge.
    if dsa_transport::socket_path::connect(&places.window_manager).is_ok() {
        log("another window manager is running for this user; this one ends");
        return Ok(());
    }
    log(&format!("dsa-wm starting (version {})", crate::VERSION));
    // The renderer's Vulkan loader finds MoltenVK through the bundle's driver description,
    // unless the environment names another. Set before any other thread runs.
    if std::env::var_os("VK_ICD_FILENAMES").is_none() {
        if let Some(driver) = bundled_vulkan_driver() {
            std::env::set_var("VK_ICD_FILENAMES", driver);
        }
    }
    let host_api = places.host_api.clone();
    let done = Arc::new(AtomicBool::new(false));
    let manager = {
        let (stop, done) = (stop.clone(), Arc::clone(&done));
        thread::Builder::new()
            .name("dsa-wm-manager".into())
            .spawn(move || {
                let served = serve(places, stop);
                done.store(true, Ordering::Relaxed);
                // The widget panels end with the rest of the window manager.
                super::widgets::end();
                served
            })
            .map_err(|e| format!("the window manager could not start: {e}"))?
    };
    // The widget panels run until the window manager stops or its manager ends; the widgets'
    // watch follows them through the service's local API.
    let start = super::widgets::PanelsStart {
        model: &dsa_host_core::DISPLAY_MODEL,
        guest: dsa_host_core::IDENTITY.guest,
        picker_url: super::settings_links::widget_picker_url,
    };
    let watch_stop = stop.clone();
    let watch: super::widgets::WidgetsWatch = Box::new(move |panels| {
        let mut starts = dsa_host_unix::socket_starts::SocketStarts::new(host_api.clone());
        let connector = UnixLocalConnector { path: host_api };
        dsa_host_core::widget_windows::sync(
            Box::new(connector),
            &mut starts,
            panels,
            &watch_stop,
            WIDGETS_BUILD,
            Arc::new(log),
        );
    });
    if let Err(why) = super::widgets::run_main(start, watch, stop.clone(), Arc::clone(&done)) {
        log(&format!("the widgets are not shown on the desktop: {why}"));
    }
    manager
        .join()
        .map_err(|_| "the window manager's thread failed".to_string())?
}

/// The window manager but its widget panels, until `stop` is set.
fn serve(places: Places, stop: Stop) -> Result<(), String> {
    let ports = match SurfacePorts::check_in(WM_LABEL, "dsa-wm") {
        Ok(ports) => Some(ports),
        Err(why) => {
            log(&why);
            None
        }
    };
    // Everything that wakes the manager's loop comes on this channel: the manager's events,
    // and the wakes of what changed outside them, each sent once until the loop takes it.
    let (events, received) = channel::<Wake>();
    let look = Wakes::new(&events, || Wake::Manager(ManagerEvent::Look));
    let covers_wake = Wakes::new(&events, || Wake::Manager(ManagerEvent::CoversChanged));
    let monitors = Wakes::new(&events, || Wake::Manager(ManagerEvent::MonitorsChanged));
    let frames = Wakes::new(&events, || Wake::Frames);
    let drawn = DrawnFrames::new();
    let presenter = Arc::new(Presenter::new(ports, drawn.clone(), frames.callback()));
    let covers = Arc::new(Covers::default());
    // The renderer runs in a process of its own, dsa-gfx, which this process starts while
    // Android runs (none runs while it is stopped) and starts again whenever it ends: a crash
    // in the renderer or MoltenVK then ends only that process, and the app windows keep their
    // last frame. It serves the guest's streams on the relay sockets.
    let sockets = (
        relay_socket(&places.user, GraphicsStreamKind::Command.port()),
        relay_socket(&places.user, GraphicsStreamKind::ProcessPipe.port()),
    );
    let client = RendererClient::new(
        Arc::clone(&presenter),
        sockets,
        display_for_area(display_or_smallest(None)),
    );
    // The renderer's word on its device wakes the manager: any change is a GPU reset,
    // followed at once.
    client.on_device_change(look.callback());
    let fds: CurrentFds = Arc::default();
    let mut launcher = UnixLauncher::installed(fds);
    if let Some(program) = renderer_program() {
        launcher.program = program;
    }
    // Fed below, once the manager's events can carry the app window settings that come with it.
    let presence = SharedPresence::new();
    if let Err(why) = spawn_supervisor_for(
        Box::new(launcher),
        Arc::clone(&client) as Arc<dyn RendererHandler>,
        BUILD.to_string(),
        stop.clone(),
        Arc::clone(&presence),
    ) {
        log(&format!(
            "graphics: the renderer cannot be started ({why}); task windows open but show no \
             frames"
        ));
    }

    // The screens, which the main thread measures, wake the manager when they change.
    super::screens::listen(monitors.callback());
    hosts::listen(
        Box::new(hosts::bind(&places.window_manager)?),
        format!("uid:{}", dsa_host_unix::socket::current_uid()),
        BUILD,
        events.clone(),
        Arc::clone(&presenter),
        Arc::clone(&covers),
        stop.clone(),
    )?;
    let (requests, to_send) = dsa_host_core::queue::channel();
    serve_requests(
        places.host_api.clone(),
        to_send,
        events.clone(),
        drawn.clone(),
    );
    watch_tasks(places.host_api.clone(), events.clone(), stop.clone());
    // Whether Android runs, from the service's watch of the status, which also says when the
    // settings were saved: the app window settings are read when the watch begins and then.
    {
        let host_api = places.host_api.clone();
        let starts = dsa_host_unix::socket_starts::SocketStarts::new(places.host_api.clone());
        let settings_api = places.host_api.clone();
        let settings_events = events.clone();
        if let Err(why) = follow_presence(
            move || connect(&host_api),
            Box::new(starts),
            presence,
            stop.clone(),
            move || match app_windows(&settings_api) {
                Ok(apps) => {
                    let _ = settings_events.send(Wake::Manager(ManagerEvent::AppWindows(apps)));
                }
                Err(why) => log(&format!(
                    "the window settings of apps cannot be read: {why}"
                )),
            },
        ) {
            log(&format!(
                "graphics: Android's state cannot be followed ({why}); the renderer starts \
                 only once"
            ));
        }
    }
    drop(events);
    let launcher = Arc::new(AppLauncher {
        folder: places.apps.clone(),
        window_host: std::env::current_exe()
            .ok()
            .and_then(|exe| installed_window_host(&exe)),
        desktop: std::env::var_os("HOME")
            .map(|home| crate::shell::app_stubs::default_desktop(Path::new(&home))),
    });
    let (pins, news, notification_work) = super::notifications::channels();
    super::notifications::show(
        places.host_api.clone(),
        places.user.root.join("notifications"),
        stop.clone(),
        &pins,
        notification_work,
        Arc::clone(&launcher),
    );
    super::clipboard::share(places.host_api.clone(), stop.clone());
    match std::env::var_os("HOME") {
        Some(home) => super::shared_folders::hold(
            home.into(),
            places.user.shared_folders(),
            places.host_api.clone(),
            stop.clone(),
        ),
        None => log("Android shows no shared folder: the user's home folder is not known"),
    }
    // Android that crashes is said in the Notification Center, as DSA's own news.
    {
        let news = Mutex::new(news.clone());
        let tell: Arc<dyn Fn(Notification) + Send + Sync> = Arc::new(move |notice| {
            let sent = news.lock().unwrap_or_else(|e| e.into_inner()).send(notice);
            if sent.is_err() {
                log("the notifications have ended; the user is not told that Android crashed");
            }
        });
        if let Err(why) = dsa_host_core::guest_crash::watch_in_background(
            Box::new(UnixLocalConnector {
                path: places.host_api.clone(),
            }),
            Box::new(dsa_host_unix::socket_starts::SocketStarts::new(
                places.host_api.clone(),
            )),
            format!("{BUILD} crash watch"),
            Arc::new(crate::ui_language::current),
            tell,
            Arc::new(|line: &str| log(line)),
        ) {
            log(&format!("a crash of Android will not be told: {why}"));
        }
    }
    dsa_host_core::notices::follow_in_background(
        Box::new(UnixLocalConnector {
            path: places.host_api.clone(),
        }),
        Box::new(dsa_host_unix::socket_starts::SocketStarts::new(
            places.host_api.clone(),
        )),
        format!("{BUILD} notices"),
        Arc::new(|line: &str| log(line)),
    );
    let side = DsaSide {
        launcher,
        syncing: Arc::default(),
        pins,
        host_api: places.host_api.clone(),
        news,
        client: Arc::clone(&client),
    };
    let platform = MacPlatform::new(
        Arc::clone(&presenter),
        requests,
        Box::new(side),
        look.clone(),
        covers_wake.clone(),
        covers,
        Arc::new(places_in(places.user.apps())),
    );
    let mut manager = Manager::new(platform);
    // A window that opens with no frame asks the guest for its task's frame until one arrives.
    // The frame a task given a size outside a drag waits for wakes the loop.
    let frame_wake = look.clone();
    manager.watch_frames(drawn, move || frame_wake.ring());
    // The title bar band on each screen, as measured so far: a measure before the wake was
    // in place was heard by no one.
    manager.caption_geometry();
    // The stop wakes the loop.
    let stop_wake = look.clone();
    let _stop_wakes = stop.close_on_stop(Closer::new(move || stop_wake.ring()));
    run_loop(
        &mut manager,
        &received,
        &presenter,
        &stop,
        &[&look, &covers_wake, &monitors, &frames],
    );
    manager.finish();
    log("dsa-wm stopped");
    Ok(())
}
