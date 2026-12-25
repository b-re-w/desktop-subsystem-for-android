//! The shared window manager's platform on a Mac: each window host's connection is its link,
//! each task's frames go through the presenter, the screens come from AppKit, and the window
//! program of an app is made active through `NSRunningApplication`. What a subsystem adds
//! (starting an app's window program, its settings, its notifications and its renderer) comes
//! through [`ManagerSide`]. [`run_loop`] runs the manager until the window manager stops.

use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use crate::compositor::caption::CaptionBand;
use crate::compositor::frame_stall::Stall;
use crate::compositor::manager_looks::earliest;
use crate::compositor::manager_wake::ManagerWake;
use crate::compositor::window_hosts::{to_wire, HostId, HostedApp, ToHost};
use crate::compositor::window_manager::{
    Focus, Manager, ManagerEvent, Platform, ProgramIcon, Route,
};
use crate::compositor::window_monitor::{ClosedSize, DesktopMonitor};
use crate::media::MediaCommand;
use crate::program_names::names;
use crate::records::AppPlaces;
use crate::tasks::TaskRequest;
use dsx_transport::Stop;
use objc2::msg_send;
use objc2::runtime::AnyObject;

use super::covers::Covers;
use super::hosts::{HostLink, Wake};
use super::present::Presenter;
use crate::objc::class;

/// What a subsystem adds to the window manager on a Mac, for apps `A` and pin requests `P`.
pub trait ManagerSide<A, P> {
    /// Starts the window program of `package`, named and drawn as `app` when it is known.
    fn start_host(&mut self, package: &str, app: Option<&A>) -> Result<(), String>;
    /// The guest's apps, as now installed: their window programs are brought up to date, away
    /// from the manager's thread.
    fn installed(&mut self, apps: &[A]);
    /// An app asks to put one of its shortcuts on the desktop. When nobody can ask the user,
    /// the answer to send at once (a no).
    fn pin_requested(&mut self, request: &P) -> Result<(), TaskRequest>;
    /// The link that opens the subsystem's settings at `package`'s page, or `None` when it is
    /// no package name.
    fn app_page_url(&self, package: &str) -> Option<String>;
    /// How many times the renderer made its GPU device again.
    fn renderer_generation(&mut self) -> u64;
    /// The guest's graphics stalled: tell the user, and restart the guest with `packages`
    /// when the stall calls for it.
    fn recover(&mut self, stall: &Stall, packages: Vec<String>);
}

/// Wakes the loop, once while the loop has not taken the last wake of its kind.
pub type Wakes<A, P> = ManagerWake<Wake<A, P>>;

/// What the manager does outside itself, on a Mac.
pub struct MacPlatform<A, P> {
    /// The window hosts' connections, by host.
    links: HashMap<HostId, Arc<HostLink>>,
    presenter: Arc<Presenter>,
    requests: dsx_protocol::queue::Sender<TaskRequest>,
    side: Box<dyn ManagerSide<A, P>>,
    /// Wakes the manager to look, when a watched window's frames turn one colour.
    look: Wakes<A, P>,
    /// Wakes the manager when a window host says a window became covered or can be seen.
    covers_wake: Wakes<A, P>,
    /// What the window hosts say of their windows being covered.
    covers: Arc<Covers>,
    /// What is remembered of each app's last window.
    records: Arc<dyn AppPlaces>,
}

impl<A, P> MacPlatform<A, P> {
    /// The platform: the presenter that shows the frames, where the manager's requests to the
    /// guest go, what the subsystem adds, the wakes of a look and of a cover change, what the
    /// window hosts say of covers, and where each app's last window is remembered.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        presenter: Arc<Presenter>,
        requests: dsx_protocol::queue::Sender<TaskRequest>,
        side: Box<dyn ManagerSide<A, P>>,
        look: Wakes<A, P>,
        covers_wake: Wakes<A, P>,
        covers: Arc<Covers>,
        records: Arc<dyn AppPlaces>,
    ) -> MacPlatform<A, P> {
        MacPlatform {
            links: HashMap::new(),
            presenter,
            requests,
            side,
            look,
            covers_wake,
            covers,
            records,
        }
    }
}

impl<A: HostedApp + Send + 'static, P: Send + 'static> Platform for MacPlatform<A, P> {
    type App = A;
    type PinRequest = P;
    type Link = Arc<HostLink>;
    type Records = Arc<dyn AppPlaces>;

    fn now(&mut self) -> Instant {
        Instant::now()
    }

    fn log(&mut self, line: &str) {
        names().log(line);
    }

    /// Through Launch Services, from the app's bundle. A Mac app's bundle is rewritten in
    /// place while it runs (only what changed is written), so a running program never keeps
    /// its new name or icon from it: it shows them as given.
    fn start_host(&mut self, package: &str, app: Option<&A>) -> Result<ProgramIcon, String> {
        self.side
            .start_host(package, app)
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
    fn host_ended(&mut self, _package: &str, _app: Option<&A>) {}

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

    fn installed(&mut self, apps: &[A]) {
        self.side.installed(apps);
    }

    fn pin_requested(&mut self, request: &P) {
        if let Err(no) = self.side.pin_requested(request) {
            // Nobody asks the user: the app hears no at once.
            if !self.request(no) {
                names().log("the request thread has ended; an app's pin request is not answered");
            }
        }
    }

    fn open_app_page(&mut self, package: &str) -> Result<(), String> {
        // Through the settings app's URL scheme, which reaches it whether it runs already
        // (in the menu bar) or has to start; arguments would reach only a new copy.
        let url = self
            .side
            .app_page_url(package)
            .ok_or_else(|| format!("{package} is not a package name"))?;
        let mut child = std::process::Command::new("/usr/bin/open")
            .arg(&url)
            .spawn()
            .map_err(|e| format!("could not open {url}: {e}"))?;
        // Waited for apart from the manager, so it leaves no zombie and holds nothing up.
        let _ = thread::Builder::new()
            .name(names().thread("app-page"))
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
        self.side.renderer_generation()
    }

    /// Nothing waits for it on a Mac: on Windows it is for that host's tests.
    fn gpu_reset_seen(&mut self) {}

    fn recover(&mut self, stall: &Stall, packages: Vec<String>) {
        self.side.recover(stall, packages);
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

    fn records(&mut self) -> Option<Arc<dyn AppPlaces>> {
        Some(Arc::clone(&self.records))
    }

    fn remembered_monitor(&mut self, places: &Arc<dyn AppPlaces>, package: &str) -> Option<String> {
        places.monitor(package)
    }

    fn remembered_closed_size(
        &mut self,
        places: &Arc<dyn AppPlaces>,
        package: &str,
    ) -> Option<ClosedSize> {
        places.closed_size(package)
    }

    fn remember_closed_size(
        &mut self,
        places: &Arc<dyn AppPlaces>,
        package: &str,
        closed: ClosedSize,
    ) -> Result<(), String> {
        places.remember_closed_size(package, closed)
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

    /// Every app has a window program of its own, which connects by itself.
    fn own_host(&mut self, _package: &str) -> Option<(HostId, Self::Link)> {
        None
    }

    /// A window program is a bundle with the app's name and icon.
    fn programs_take_app_names(&self) -> bool {
        true
    }

    /// The window program reports its display.
    fn opened_dpi(&mut self, _window: i32) -> Option<u32> {
        None
    }

    /// AppKit windows are placed before they are shown.
    fn knows_opening_monitor(&self) -> bool {
        true
    }

    /// The bundle takes the app's name and icon when its program starts.
    fn app_changed(&mut self, _app: &Self::App) {}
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

/// The manager's loop: it sleeps until an event comes, one of its windows' timers is due, or
/// a frame that waits for its window host is due ([`Presenter::next_due`]); with none of them
/// it sleeps for good. `wakes` are the look, covers, monitors and frames wakes, in that order.
pub fn run_loop<A: HostedApp + Send + 'static, P: Send + 'static>(
    manager: &mut Manager<MacPlatform<A, P>>,
    received: &Receiver<Wake<A, P>>,
    presenter: &Presenter,
    stop: &Stop,
    wakes: &[&Wakes<A, P>; 4],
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
                    names().log(
                        "an event from the guest or a window could not be handled; it is skipped",
                    );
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
    use crate::compositor::window_sizing::vectors::TIMING;
    use crate::compositor::window_sizing::MANAGER_TICK;

    #[test]
    fn nfr8_the_macos_manager_keeps_the_shared_timing() {
        // The manager's looks are paced by the shared manager, and a frame goes without its
        // window host's answer after the shared wait: the same on every host.
        assert_eq!(MANAGER_TICK, TIMING.tick);
        assert_eq!(super::super::frame_slots::PRESENT_WAIT, TIMING.present_wait);
    }
}
