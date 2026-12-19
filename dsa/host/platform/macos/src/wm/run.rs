//! Running the window manager: the renderer, the graphics streams, the window hosts, the
//! service's task watch, and the manager loop that ties them together.
//!
//! Each connection to the service runs on a thread of its own and reconnects when the
//! service restarts. A broken stream, a dead guest, a window host that misbehaves or a
//! missing renderer is reported and waited out; none of it ends the window manager.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use dsa_host_core::android_presence::{follow_in_background as follow_presence, SharedPresence};
use dsa_host_core::app_windows::AppWindows;
use dsa_host_core::background::MediaCommand;
use dsa_host_core::compositor::caption::CaptionBand;
use dsa_host_core::compositor::frame_stall::{restart_in_background, Stall, StallNotice};
use dsa_host_core::compositor::manager_looks::earliest;
use dsa_host_core::compositor::manager_wake::ManagerWake;
use dsa_host_core::compositor::resize_queue::{DrawnFrames, ResizeQueue};
use dsa_host_core::compositor::task_watch::{follow_tasks, next_batch, send_request, TaskFeed};
use dsa_host_core::compositor::window_hosts::{to_wire, HostId, ToHost};
use dsa_host_core::compositor::window_manager::{
    Focus, Manager, ManagerEvent, Platform, ProgramIcon, Route,
};
use dsa_host_core::compositor::window_monitor::{
    remember_closed_size, remembered_closed_size, remembered_monitor, ClosedSize, DesktopMonitor,
};
use dsa_host_core::compositor::GraphicsStreamKind;
use dsa_host_core::guest_display::{display_for_area, display_or_smallest};
use dsa_host_core::host_api::HostApiClient;
use dsa_host_core::notifications::Notification;
use dsa_host_core::renderer::{spawn_supervisor_for, RendererHandler};
use dsa_host_core::tasks::{AppInfo, PinShortcutRequest, TaskRequest};
use dsa_host_unix::renderer_launch::{CurrentFds, UnixLauncher};
use dsa_host_unix::socket::UnixLocalConnector;
use dsa_transport::{Closer, Stop};
use objc2::msg_send;
use objc2::runtime::AnyObject;

use super::covers::Covers;
use super::hosts::{self, connect, HostLink, BUILD};
use super::launch::{installed_window_host, AppLauncher};
use super::log;
use super::present::Presenter;
use super::settings_links::app_page_url;
use crate::compositor::surface_port::SurfacePorts;
use crate::compositor::window_host::{support_folder, window_manager_socket};
use crate::gfx::client::RendererClient;
use crate::host_config::{user_folders, user_root_in, MacHostConfig, UserFolders};
use crate::launchd::WM_LABEL;
use crate::objc::class;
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
type Wakes = ManagerWake<Wake>;

/// What the manager does outside itself, on a Mac.
struct MacPlatform {
    /// The window hosts' connections, by host.
    links: HashMap<HostId, Arc<HostLink>>,
    presenter: Arc<Presenter>,
    requests: Sender<TaskRequest>,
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
    /// Wakes the manager to look, when a watched window's frames turn one colour.
    look: Wakes,
    /// Wakes the manager when a window host says a window became covered or can be seen.
    covers_wake: Wakes,
    /// What the window hosts say of their windows being covered.
    covers: Arc<Covers>,
    /// Where what is remembered of each app's last window is kept.
    records: PathBuf,
}

impl Platform for MacPlatform {
    type App = AppInfo;
    type PinRequest = PinShortcutRequest;
    type Link = Arc<HostLink>;
    type Records = PathBuf;

    fn now(&mut self) -> Instant {
        Instant::now()
    }

    fn log(&mut self, line: &str) {
        log(line);
    }

    /// Through Launch Services, from the app's bundle. A Mac app's bundle is rewritten in
    /// place while it runs (only what changed is written), so a running program never keeps
    /// its new name or icon from it: it shows them as given.
    fn start_host(&mut self, package: &str, app: Option<&AppInfo>) -> Result<ProgramIcon, String> {
        self.launcher
            .start(package, app)
            .map(|()| ProgramIcon::AsGiven)
    }

    /// Nothing to do: the window hosts' listener fails only when this process has no
    /// descriptor left for a new connection, which only a connection that ends gives back, and
    /// it waits for that already. A program that starts gives nothing back.
    fn host_starting(&mut self) {}

    fn attached(&mut self, host: HostId, link: Arc<HostLink>) {
        self.links.insert(host, link);
    }

    fn detached(&mut self, host: HostId) {
        self.links.remove(&host);
    }

    fn connected(&self, host: HostId) -> bool {
        self.links.contains_key(&host)
    }

    fn send(&mut self, host: HostId, message: &ToHost) {
        if let Some(link) = self.links.get(&host) {
            link.send(to_wire(message));
        }
    }

    /// The window host that opens a focused window is made the active app, as the user's
    /// action that opened it asked.
    fn give_foreground(&mut self, host: HostId) {
        if let Some(link) = self.links.get(&host) {
            activate_program(link.process_id());
        }
    }

    fn disconnect(&mut self, host: HostId) {
        if let Some(link) = self.links.remove(&host) {
            link.close();
        }
        self.presenter.drop_host(host);
    }

    fn close_connections(&mut self) {
        for link in self.links.values() {
            link.close();
        }
    }

    /// Nothing waits for the program's end: the app's bundle took the new name and icon while
    /// it ran ([`MacPlatform::start_host`]).
    fn host_ended(&mut self, _package: &str, _app: Option<&AppInfo>) {}

    /// Nothing waits for the process's end: a Mac app's bundle is not held by its running
    /// program, so nothing is let go when it ends.
    fn host_exited(&mut self, _package: &str) {}

    /// The program's wait status: a signal that a fault or an abort raises is a crash.
    fn ended_by_crash(&self, exit: u32) -> bool {
        super::program_end::ended_by_crash(exit)
    }

    fn request(&mut self, request: TaskRequest) -> bool {
        self.requests.send(request).is_ok()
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

    fn pin_requested(&mut self, request: &PinShortcutRequest) {
        if self.pins.send(request.clone()).is_err() {
            // Nobody asks the user: the app hears no at once.
            let no = TaskRequest::AnswerPinShortcut {
                request_id: request.request_id,
                accepted: false,
            };
            if !self.request(no) {
                log("the request thread has ended; an app's pin request is not answered");
            }
        }
    }

    fn open_app_page(&mut self, package: &str) -> Result<(), String> {
        // Through the settings app's URL scheme, which reaches it whether it runs already
        // (in the menu bar) or has to start; arguments would reach only a new copy.
        let url =
            app_page_url(package).ok_or_else(|| format!("{package} is not a package name"))?;
        let mut child = std::process::Command::new("/usr/bin/open")
            .arg(&url)
            .spawn()
            .map_err(|e| format!("could not open {url}: {e}"))?;
        // Waited for apart from the manager, so it leaves no zombie and holds nothing up.
        let _ = thread::Builder::new()
            .name("dsa-wm-app-page".into())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }

    /// A Mac task window has no media buttons of its own (the app's media session is shown
    /// in the system's Now Playing), so none is ever pressed.
    fn media_pressed(&mut self, _package: String, _command: MediaCommand) -> bool {
        true
    }

    /// A minimized window shows nothing on a Mac (the Dock shows its picture from when it was
    /// minimized), so its frames stop and its surfaces go until it is shown again.
    fn minimized_keeps_frames(&self) -> bool {
        false
    }

    fn open_frames(&mut self, host: HostId, window: i32) {
        if let Some(link) = self.links.get(&host) {
            self.presenter.open(window, Arc::clone(link));
        }
    }

    fn hand_over_frames(&mut self, host: HostId, window: i32) {
        if let Some(link) = self.links.get(&host) {
            self.presenter.hand_over(window, Arc::clone(link));
        }
    }

    fn close_frames(&mut self, window: i32) {
        self.presenter.close(window);
    }

    fn routes(&mut self, routes: &[Route]) {
        self.presenter.set_routes(routes);
    }

    fn unroute(&mut self) {
        self.presenter.set_routes(&[]);
    }

    /// Nothing reads the list on a Mac: on Windows it is for that host's tests.
    fn listed(&mut self, _windows: Vec<i32>) {}

    fn frames_shown(&mut self) -> u64 {
        self.presenter.frames_shown()
    }

    /// The window manager holds no GPU device on a Mac: the frames are in IOSurfaces, which
    /// outlive a GPU reset, and only the renderer's device is made again.
    fn recover_device(&mut self) {}

    /// No device of its own ([`MacPlatform::recover_device`]), so never made again.
    fn gpu_generation(&mut self) -> u64 {
        0
    }

    /// It changes the moment the renderer finds its device lost or makes it again, and the
    /// renderer's word wakes the manager.
    fn renderer_generation(&mut self) -> u64 {
        self.client.device_changes()
    }

    /// Nothing waits for it on a Mac: on Windows it is for that host's tests.
    fn gpu_reset_seen(&mut self) {}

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

    fn blank_frames(&mut self) -> Vec<(i32, bool)> {
        self.presenter.blank_frames()
    }

    fn watch_blank_frames(&mut self, windows: &[i32]) {
        self.presenter
            .watch_blank_frames(windows, self.look.callback());
    }

    /// The window hosts say it of each window as AppKit tells them; the manager hears each
    /// change from now on.
    fn start_cover_events(&mut self) -> Result<(), String> {
        self.covers.listen(Some(self.covers_wake.callback()));
        Ok(())
    }

    fn stop_cover_events(&mut self) {
        self.covers.listen(None);
    }

    fn covered_windows(&mut self) -> BTreeSet<i32> {
        let presenter = &self.presenter;
        self.covers.covered(|window| presenter.host_of(window))
    }

    fn desktop_monitors(&mut self) -> Vec<DesktopMonitor> {
        super::screens::monitors()
    }

    fn caption_band_at(&mut self, dpi: u32) -> CaptionBand {
        super::screens::band_at(dpi)
    }

    fn records(&mut self) -> Option<PathBuf> {
        Some(self.records.clone())
    }

    fn remembered_monitor(&mut self, apps: &PathBuf, package: &str) -> Option<String> {
        remembered_monitor(apps, package)
    }

    fn remembered_closed_size(&mut self, apps: &PathBuf, package: &str) -> Option<ClosedSize> {
        remembered_closed_size(apps, package)
    }

    fn remember_closed_size(
        &mut self,
        apps: &PathBuf,
        package: &str,
        closed: ClosedSize,
    ) -> Result<(), String> {
        remember_closed_size(apps, package, closed)
    }

    /// Nothing to tell: on a Mac the game controllers follow the front app (`dsa-devices`
    /// hears which app is active from the system), and the window host with the keyboard
    /// focus hears them itself.
    fn focus(&mut self, _focus: &Focus) {}

    /// Nothing follows it on a Mac: on Windows it turns the system's touch gestures off while
    /// a task window is in front, and a Mac has no such gestures over a window.
    fn focused(&mut self, _any: bool) {}

    /// Nothing follows it on a Mac: on Windows it starts the trim of the window manager's idle
    /// memory, and macOS reclaims an idle process's memory itself, with no call to ask for it.
    fn windows_shown(&mut self, _shown: bool) {}

    /// Nothing follows it on a Mac: on Windows it says when the task windows' Direct3D device
    /// goes, and the window manager here holds no GPU device.
    fn note_windows(&mut self) {}

    /// Nothing traces it on a Mac: the stage trace of a resize is the Windows host's.
    fn trace_resized(&mut self, _task_id: i32, _size: (u32, u32)) {}

    /// Nothing waits for it on a Mac: on Windows it is for that host's tests.
    fn sized(&mut self, _task_id: i32, _size: (u32, u32), _requests: &[TaskRequest]) {}
}

/// Makes the app of process `process_id` the active app
/// (`-[NSRunningApplication activateWithOptions:]`). Since macOS 14 the system lets it only
/// while the active app yields; before, it is done at once.
fn activate_program(process_id: u32) {
    let Ok(pid) = i32::try_from(process_id) else {
        return;
    };
    // NSApplicationActivateIgnoringOtherApps.
    const IGNORING_OTHER_APPS: usize = 1 << 1;
    unsafe {
        let Ok(apps) = class(c"NSRunningApplication") else {
            return;
        };
        let app: *mut AnyObject = msg_send![apps, runningApplicationWithProcessIdentifier: pid];
        if app.is_null() {
            return;
        }
        let _: bool = msg_send![app, activateWithOptions: IGNORING_OTHER_APPS];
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
    requests: Receiver<TaskRequest>,
    events: Sender<Wake>,
    drawn: DrawnFrames,
) {
    let _ = thread::Builder::new()
        .name("dsa-wm-requests".into())
        .spawn(move || {
            let mut client: Option<HostApiClient> = None;
            let mut queue = ResizeQueue::new(drawn);
            // Sizes held for a frame are looked at again every few milliseconds; with none
            // held, the next request is waited for.
            while let Some(incoming) = next_batch(&requests, queue.waiting()) {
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
    if std::os::unix::net::UnixStream::connect(&places.window_manager).is_ok() {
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
    let (requests, to_send) = channel();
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
    let platform = MacPlatform {
        links: HashMap::new(),
        presenter: Arc::clone(&presenter),
        requests,
        launcher,
        syncing: Arc::default(),
        pins,
        host_api: places.host_api.clone(),
        news,
        client: Arc::clone(&client),
        look: look.clone(),
        covers_wake: covers_wake.clone(),
        covers,
        records: places.user.apps(),
    };
    let mut manager = Manager::new(platform);
    // A window that opens with no frame asks the guest for its task's frame until one arrives.
    manager.watch_frames(drawn);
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

/// The manager's loop: it sleeps until an event comes, one of its windows' timers is due, or
/// a frame that waits for its window host is due ([`Presenter::next_due`]); with none of them
/// it sleeps for good. `wakes` are the look, covers, monitors and frames wakes, in that order.
fn run_loop(
    manager: &mut Manager<MacPlatform>,
    received: &Receiver<Wake>,
    presenter: &Presenter,
    stop: &Stop,
    wakes: &[&Wakes; 4],
) {
    let [look, covers, monitors, frames] = *wakes;
    while !stop.is_stopped() {
        let mut next = manager.next_wake();
        earliest(&mut next, presenter.next_due());
        let woken = match next {
            Some(at) => received.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => received.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match woken {
            Ok(Wake::Frames) => {
                // Only the presenter has something due: the manager has nothing new.
                frames.taken();
                presenter.tick(Instant::now());
                continue;
            }
            Ok(Wake::Manager(event)) => {
                // A wake taken: the next ring of its kind sends another.
                match &event {
                    ManagerEvent::Look => look.taken(),
                    ManagerEvent::CoversChanged => covers.taken(),
                    ManagerEvent::MonitorsChanged => monitors.taken(),
                    _ => {}
                }
                // A failure in the rules must not end the window manager; the event is lost.
                let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    manager.handle(event)
                }));
                if handled.is_err() {
                    log("an event from Android or a window could not be handled; it is skipped");
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        presenter.tick(Instant::now());
        manager.after_wake();
    }
}

#[cfg(test)]
mod tests {
    use dsa_host_core::compositor::window_sizing::vectors::TIMING;
    use dsa_host_core::compositor::window_sizing::MANAGER_TICK;

    #[test]
    fn nfr8_the_macos_manager_keeps_the_shared_timing() {
        // The manager's looks are paced by the shared manager, and a frame goes without its
        // window host's answer after the shared wait: the same on every host.
        assert_eq!(MANAGER_TICK, TIMING.tick);
        assert_eq!(super::super::frame_slots::PRESENT_WAIT, TIMING.present_wait);
    }
}
