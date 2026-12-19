//! The shared window manager's platform where the task windows are the window manager's own,
//! drawn in its process, rather than another program's (a Wayland desktop).
//!
//! The rules are the shared [`Manager`]'s, as on every host. Each app has a window host here
//! too, but it is no program: it attaches the moment it is started ([`Platform::own_host`]),
//! and what the manager sends it becomes the change it stands for
//! ([`window_change`]), carried out on [`OwnWindows`]. A window opens at once, on the monitor
//! the desktop puts it on, and takes its size there then ([`Platform::opened_dpi`]).
//!
//! What a subsystem adds (its requests to the guest, its launcher entries, its questions about
//! shortcuts, its settings app, its renderer and what tells the user of a stall, and who hears
//! the focus) comes through [`OwnWindowsSide`].

use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use crate::compositor::caption::CaptionBand;
use crate::compositor::frame_stall::Stall;
use crate::compositor::task_windows::WindowChange;
use crate::compositor::window_hosts::{window_change, FromHost, HostId, HostedApp, ToHost};
use crate::compositor::window_manager::{
    Focus, Manager, ManagerEvent, Platform, ProgramIcon, Route,
};
use crate::compositor::window_monitor::{ClosedSize, DesktopMonitor};
use crate::media::MediaCommand;
use crate::program_names::names;
use crate::tasks::TaskRequest;

/// The task windows of the window manager's own process, and the desktop they are on.
pub trait OwnWindows<A> {
    /// Carries out one of the task rules' changes on its window.
    fn change(&mut self, change: &WindowChange);
    /// The DPI of the monitor `window` is on now; `None` when there is no such window.
    fn dpi(&self, window: i32) -> Option<u32>;
    /// Whether `window` is open.
    fn has_window(&self, window: i32) -> bool;
    /// The guest told of `app`: its windows, and those that open later, show it as it says.
    fn set_app(&mut self, app: &A);
    /// The desktop's monitors.
    fn monitors(&self) -> Vec<DesktopMonitor>;
    /// The title bar band a task window shows on a monitor of `dpi`.
    fn caption_band_at(&self, dpi: u32) -> CaptionBand;
    /// Whether the desktop can say which monitor a window opens on before it opens.
    fn knows_opening_monitor(&self) -> bool;
}

/// What a subsystem adds to the window manager whose windows are its own, for apps `A` and pin
/// requests `P`.
pub trait OwnWindowsSide<A, P> {
    /// Sends `request` to the guest. False when requests no longer reach it.
    fn request(&mut self, request: TaskRequest) -> bool;
    /// The apps installed in the guest, as they are now.
    fn installed(&mut self, apps: &[A]);
    /// The guest told of `app`. True when it is new or differs from what was known of it, so
    /// its windows show it anew.
    fn app_changed(&mut self, app: &A) -> bool;
    /// An app asks to put one of its shortcuts on the desktop. When nobody can ask the user,
    /// the answer to send at once (a no).
    fn pin_requested(&mut self, request: &P) -> Result<(), TaskRequest>;
    /// Opens the settings app on the Apps page at `package`.
    fn open_app_page(&mut self, package: &str) -> Result<(), String>;
    /// How many times the renderer made its GPU device again.
    fn renderer_generation(&mut self) -> u64;
    /// The guest's graphics stalled: tell the user, and restart the guest with `packages`
    /// when the stall calls for it.
    fn recover(&mut self, stall: &Stall, packages: Vec<String>);
    /// Which task windows are the active window, after a change.
    fn focus(&mut self, focus: &Focus);
    /// The time now. Every rule reads the clock here.
    fn now(&mut self) -> Instant {
        Instant::now()
    }
    /// Writes a line to the log.
    fn log(&mut self, line: &str) {
        names().log(line);
    }
}

/// What the manager does outside itself when the task windows are its own.
pub struct OwnWindowsPlatform<W, A, P> {
    windows: W,
    side: Box<dyn OwnWindowsSide<A, P>>,
    /// The package of each window host, while it is attached.
    hosts: HashMap<HostId, String>,
    /// The window host each shown window belongs to.
    shown_by: HashMap<i32, HostId>,
    /// The last window host given.
    last_host: u64,
    /// Where each display's frames go, as the manager last said.
    routes: HashMap<u32, Route>,
    /// How many frames have reached a task window.
    frames_shown: u64,
}

impl<W, A, P> OwnWindowsPlatform<W, A, P> {
    /// The platform of `windows`, with what the subsystem adds.
    pub fn new(windows: W, side: Box<dyn OwnWindowsSide<A, P>>) -> OwnWindowsPlatform<W, A, P> {
        OwnWindowsPlatform {
            windows,
            side,
            hosts: HashMap::new(),
            shown_by: HashMap::new(),
            last_host: 0,
            routes: HashMap::new(),
            frames_shown: 0,
        }
    }

    pub fn windows(&self) -> &W {
        &self.windows
    }

    pub fn windows_mut(&mut self) -> &mut W {
        &mut self.windows
    }

    pub fn side_mut(&mut self) -> &mut dyn OwnWindowsSide<A, P> {
        self.side.as_mut()
    }

    /// The window host that shows `window`, while it is shown.
    pub fn host_of(&self, window: i32) -> Option<HostId> {
        self.shown_by.get(&window).copied()
    }

    /// Where the frames of display `display_id` go: the window that shows its task.
    pub fn route(&self, display_id: u32) -> Option<Route> {
        self.routes.get(&display_id).copied()
    }

    /// A frame reached a task window.
    pub fn frame_shown(&mut self) {
        self.frames_shown += 1;
    }
}

impl<W: OwnWindows<A>, A: HostedApp, P> Platform for OwnWindowsPlatform<W, A, P> {
    type App = A;
    type PinRequest = P;
    type Link = ();
    type Records = ();

    fn now(&mut self) -> Instant {
        self.side.now()
    }

    fn log(&mut self, line: &str) {
        self.side.log(line);
    }

    /// Nothing to start: the window host is the platform's own ([`Platform::own_host`]).
    fn start_host(&mut self, _package: &str, _app: Option<&A>) -> Result<ProgramIcon, String> {
        Ok(ProgramIcon::AsGiven)
    }

    fn host_starting(&mut self) {}

    /// Recorded when it was given ([`Platform::own_host`]).
    fn attached(&mut self, _host: HostId, _link: ()) {}

    fn detached(&mut self, host: HostId) {
        self.forget(host);
    }

    fn connected(&self, host: HostId) -> bool {
        self.hosts.contains_key(&host)
    }

    fn send(&mut self, host: HostId, message: &ToHost) {
        let Some(package) = self.hosts.get(&host) else {
            return;
        };
        match message {
            ToHost::Show { task_id, .. } => {
                self.shown_by.insert(*task_id, host);
            }
            ToHost::Close { task_id } => {
                self.shown_by.remove(task_id);
            }
            _ => {}
        }
        if let Some(change) = window_change(message, package) {
            self.windows.change(&change);
        }
    }

    /// Nothing to give: the desktop activates a window as it opens.
    fn give_foreground(&mut self, _host: HostId) {}

    fn disconnect(&mut self, host: HostId) {
        self.forget(host);
    }

    fn close_connections(&mut self) {
        self.hosts.clear();
        self.shown_by.clear();
    }

    /// No program ran, so nothing takes a name or icon when it ends.
    fn host_ended(&mut self, _package: &str, _app: Option<&A>) {}

    fn host_exited(&mut self, _package: &str) {}

    /// No window program runs, so none crashes.
    fn ended_by_crash(&self, _exit: u32) -> bool {
        false
    }

    fn request(&mut self, request: TaskRequest) -> bool {
        self.side.request(request)
    }

    fn installed(&mut self, apps: &[A]) {
        for app in apps {
            self.windows.set_app(app);
        }
        self.side.installed(apps);
    }

    fn pin_requested(&mut self, request: &P) {
        if let Err(no) = self.side.pin_requested(request) {
            // Nobody asks the user: the app hears no at once.
            if !self.side.request(no) {
                self.side
                    .log("the request thread has ended; an app's pin request is not answered");
            }
        }
    }

    fn open_app_page(&mut self, package: &str) -> Result<(), String> {
        self.side.open_app_page(package)
    }

    /// These windows show no media buttons, so none is ever pressed.
    fn media_pressed(&mut self, _package: String, _command: MediaCommand) -> bool {
        true
    }

    /// A minimized window keeps its frames: it draws them in this process, and shows its
    /// newest one as soon as it is shown again.
    fn minimized_keeps_frames(&self) -> bool {
        true
    }

    /// The frames are drawn in this process, by route ([`OwnWindowsPlatform::route`]).
    fn open_frames(&mut self, _host: HostId, _window: i32) {}

    fn hand_over_frames(&mut self, _host: HostId, _window: i32) {}

    fn close_frames(&mut self, _window: i32) {}

    fn routes(&mut self, routes: &[Route]) {
        self.routes = routes
            .iter()
            .map(|route| (route.display_id, *route))
            .collect();
    }

    fn unroute(&mut self) {
        self.routes.clear();
    }

    fn listed(&mut self, _windows: Vec<i32>) {}

    fn frames_shown(&mut self) -> u64 {
        self.frames_shown
    }

    /// The window manager holds no GPU device of its own: the renderer's is the one made again.
    fn recover_device(&mut self) {}

    fn gpu_generation(&mut self) -> u64 {
        0
    }

    fn renderer_generation(&mut self) -> u64 {
        self.side.renderer_generation()
    }

    fn gpu_reset_seen(&mut self) {}

    fn recover(&mut self, stall: &Stall, packages: Vec<String>) {
        self.side.recover(stall, packages);
    }

    /// No frame is looked at for one colour: these windows start with the window manager,
    /// and one that shows one colour after it started again stays open, as it always has here.
    fn blank_frames(&mut self) -> Vec<(i32, bool)> {
        Vec::new()
    }

    fn watch_blank_frames(&mut self, _tasks: &[i32]) {}

    /// The desktop tells a window when it does not show it at all, in the window's own
    /// configure ([`FromHost::Shown`]), and nothing of which windows others cover.
    fn start_cover_events(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn stop_cover_events(&mut self) {}

    fn covered_windows(&mut self) -> BTreeSet<i32> {
        BTreeSet::new()
    }

    fn desktop_monitors(&mut self) -> Vec<DesktopMonitor> {
        self.windows.monitors()
    }

    fn caption_band_at(&mut self, dpi: u32) -> CaptionBand {
        self.windows.caption_band_at(dpi)
    }

    /// Nothing is remembered of an app's last window here.
    fn records(&mut self) -> Option<()> {
        None
    }

    fn remembered_monitor(&mut self, _records: &(), _package: &str) -> Option<String> {
        None
    }

    fn remembered_closed_size(&mut self, _records: &(), _package: &str) -> Option<ClosedSize> {
        None
    }

    fn remember_closed_size(
        &mut self,
        _records: &(),
        _package: &str,
        _closed: ClosedSize,
    ) -> Result<(), String> {
        Ok(())
    }

    fn focus(&mut self, focus: &Focus) {
        self.side.focus(focus);
    }

    fn focused(&mut self, _any: bool) {}

    fn windows_shown(&mut self, _shown: bool) {}

    fn note_windows(&mut self) {}

    fn trace_resized(&mut self, _task_id: i32, _size: (u32, u32)) {}

    fn sized(&mut self, _task_id: i32, _size: (u32, u32), _requests: &[TaskRequest]) {}

    fn own_host(&mut self, package: &str) -> Option<(HostId, ())> {
        self.last_host += 1;
        let host = HostId(self.last_host);
        self.hosts.insert(host, package.to_string());
        Some((host, ()))
    }

    fn programs_take_app_names(&self) -> bool {
        false
    }

    fn opened_dpi(&mut self, window: i32) -> Option<u32> {
        self.windows.dpi(window)
    }

    fn knows_opening_monitor(&self) -> bool {
        self.windows.knows_opening_monitor()
    }

    fn app_changed(&mut self, app: &A) {
        if self.side.app_changed(app) {
            self.windows.set_app(app);
        }
    }
}

impl<W, A, P> OwnWindowsPlatform<W, A, P> {
    fn forget(&mut self, host: HostId) {
        self.hosts.remove(&host);
        self.shown_by.retain(|_, by| *by != host);
    }
}

/// The manager of a platform whose windows are its own.
pub type OwnManager<W, A, P> = Manager<OwnWindowsPlatform<W, A, P>>;

/// A window reported what the user did to it: to the manager, from the window host that shows
/// it. A report of a window that is not shown is dropped.
pub fn report<W: OwnWindows<A>, A: HostedApp, P>(
    manager: &mut OwnManager<W, A, P>,
    report: FromHost,
) {
    let Some(host) = manager.platform().host_of(report.task_id()) else {
        return;
    };
    manager.handle(ManagerEvent::Report { host, report });
}

/// Where a frame of display `display_id` goes: the window, by its ID, and the task that drew
/// it. `None` for a display no window shows. A frame that reaches an open window is counted.
pub fn frame_target<W: OwnWindows<A>, A: HostedApp, P>(
    manager: &mut OwnManager<W, A, P>,
    display_id: u32,
) -> Option<(i32, i32)> {
    let route = manager.platform().route(display_id)?;
    let platform = manager.platform_mut();
    if platform.windows().has_window(route.window) {
        platform.frame_shown();
    }
    Some((route.window, route.task_id))
}
