//! The window manager's rules, through a fake platform.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use super::*;
use crate::app_windows::{AppWindowSettings, AppWindows};
use crate::background::MediaCommand;
use crate::compositor::caption::CaptionBand;
use crate::compositor::frame_stall::Stall;
use crate::compositor::window_hosts::{
    FromHost, HostId, MediaButton, MediaButtons, MenuAction, ToHost,
};
use crate::compositor::window_monitor::{ClosedSize, DesktopMonitor};
use crate::keys::KeysOutcome;
use crate::screenshot::{CaptureAsk, FrameCapture, WindowPicture};
use crate::tasks::{AppInfo, Bounds, PinShortcutRequest, Task, TaskEvent, TaskRequest};

/// A platform that records what it is asked, with a clock the tests move.
#[derive(Default)]
struct Fake {
    clock: Option<Instant>,
    /// Every call, in order, for the tests that look at the order.
    calls: Vec<String>,
    started: Vec<String>,
    refuse_start: bool,
    older_icon: bool,
    starting: usize,
    connected: BTreeSet<HostId>,
    sent: Vec<(HostId, ToHost)>,
    disconnected: Vec<HostId>,
    connections_closed: bool,
    ended: Vec<String>,
    exited: Vec<String>,
    /// What this platform calls a crash; `None` for an exception's status, as Windows says.
    crash_meaning: Option<fn(u32) -> bool>,
    requests: Vec<TaskRequest>,
    /// How many more requests reach the guest; `None` for all of them.
    requests_reach: Option<usize>,
    tried: usize,
    /// Each frame the guest was asked for: the task, and how many displays had a route and how
    /// many messages the window hosts had been sent by then.
    frames_asked: Vec<(i32, usize, usize)>,
    installed: Vec<String>,
    /// The apps' requests to pin a shortcut, by request.
    pins: Vec<u32>,
    app_pages: Vec<String>,
    media: Vec<(String, MediaCommand)>,
    media_gone: bool,
    drops_minimized: bool,
    frames_closed: Vec<i32>,
    routes: Vec<Route>,
    unrouted: usize,
    listed: Vec<i32>,
    frames: u64,
    gpu: u64,
    renderer: u64,
    resets_seen: usize,
    recovered: Vec<(bool, Vec<String>)>,
    blank: Vec<(i32, bool)>,
    watched: Vec<i32>,
    hearing: bool,
    covered: BTreeSet<i32>,
    monitors: Vec<DesktopMonitor>,
    last_monitor: BTreeMap<String, String>,
    remembered: Vec<(String, ClosedSize)>,
    refuse_remember: bool,
    focus: Vec<Focus>,
    fronts: Vec<bool>,
    sized: Vec<(i32, (u32, u32))>,
}

impl Fake {
    fn new() -> Fake {
        Fake {
            clock: Some(Instant::now()),
            ..Fake::default()
        }
    }

    fn call(&mut self, call: String) {
        self.calls.push(call);
    }
}

impl Platform for Fake {
    type App = AppInfo;
    type PinRequest = PinShortcutRequest;
    type Link = ();
    type Records = ();

    fn now(&mut self) -> Instant {
        self.clock.expect("the fake's clock is set")
    }
    fn log(&mut self, line: &str) {
        self.call(format!("log: {line}"));
    }
    fn start_host(&mut self, package: &str, _app: Option<&AppInfo>) -> Result<ProgramIcon, String> {
        self.call(format!("start_host {package}"));
        if self.refuse_start {
            return Err("no program".into());
        }
        self.started.push(package.to_string());
        Ok(if self.older_icon {
            ProgramIcon::Older
        } else {
            ProgramIcon::AsGiven
        })
    }
    fn host_starting(&mut self) {
        self.call("host_starting".into());
        self.starting += 1;
    }
    fn attached(&mut self, host: HostId, _link: ()) {
        self.call(format!("attached {}", host.0));
        self.connected.insert(host);
    }
    fn detached(&mut self, host: HostId) {
        self.call(format!("detached {}", host.0));
        self.connected.remove(&host);
    }
    fn connected(&self, host: HostId) -> bool {
        self.connected.contains(&host)
    }
    fn send(&mut self, host: HostId, message: &ToHost) {
        let what = match message {
            ToHost::Show { task_id, .. } => format!("Show {task_id}"),
            ToHost::Close { task_id } => format!("Close {task_id}"),
            _ => "other".to_string(),
        };
        self.call(format!("send {} {what}", host.0));
        self.sent.push((host, message.clone()));
    }
    fn give_foreground(&mut self, host: HostId) {
        self.call(format!("give_foreground {}", host.0));
    }
    fn disconnect(&mut self, host: HostId) {
        self.call(format!("disconnect {}", host.0));
        self.connected.remove(&host);
        self.disconnected.push(host);
    }
    fn close_connections(&mut self) {
        self.call("close_connections".into());
        self.connections_closed = true;
    }
    fn host_ended(&mut self, package: &str, _app: Option<&AppInfo>) {
        self.call(format!("host_ended {package}"));
        self.ended.push(package.to_string());
    }
    fn host_exited(&mut self, package: &str) {
        self.call(format!("host_exited {package}"));
        self.exited.push(package.to_string());
    }
    fn ended_by_crash(&self, exit: u32) -> bool {
        match self.crash_meaning {
            Some(crashed) => crashed(exit),
            None => crate::compositor::program_exit::ended_by_crash(exit),
        }
    }
    fn request(&mut self, request: TaskRequest) -> bool {
        self.tried += 1;
        match &mut self.requests_reach {
            Some(0) => return false,
            Some(left) => *left -= 1,
            None => {}
        }
        if let TaskRequest::RequestFrame { task_id } = &request {
            let asked = (*task_id, self.routes.len(), self.sent.len());
            self.frames_asked.push(asked);
        }
        self.requests.push(request);
        true
    }
    fn installed(&mut self, apps: &[AppInfo]) {
        self.installed = apps.iter().map(|a| a.package_name.clone()).collect();
    }
    fn pin_requested(&mut self, request: &PinShortcutRequest) {
        self.pins.push(request.request_id);
    }
    fn open_app_page(&mut self, package: &str) -> Result<(), String> {
        self.app_pages.push(package.to_string());
        Ok(())
    }
    fn media_pressed(&mut self, package: String, command: MediaCommand) -> bool {
        if self.media_gone {
            return false;
        }
        self.media.push((package, command));
        true
    }
    fn minimized_keeps_frames(&self) -> bool {
        !self.drops_minimized
    }
    fn open_frames(&mut self, host: HostId, window: i32) {
        self.call(format!("open_frames {} {window}", host.0));
    }
    fn hand_over_frames(&mut self, host: HostId, window: i32) {
        self.call(format!("hand_over_frames {} {window}", host.0));
    }
    fn close_frames(&mut self, window: i32) {
        self.call(format!("close_frames {window}"));
        self.frames_closed.push(window);
    }
    fn routes(&mut self, routes: &[Route]) {
        self.routes = routes.to_vec();
    }
    fn unroute(&mut self) {
        self.call("unroute".into());
        self.unrouted += 1;
        self.routes.clear();
    }
    fn listed(&mut self, windows: Vec<i32>) {
        self.listed = windows;
    }
    fn frames_shown(&mut self) -> u64 {
        self.call("frames_shown".into());
        self.frames
    }
    fn recover_device(&mut self) {
        self.call("recover_device".into());
    }
    fn gpu_generation(&mut self) -> u64 {
        self.call("gpu_generation".into());
        self.gpu
    }
    fn renderer_generation(&mut self) -> u64 {
        self.call("renderer_generation".into());
        self.renderer
    }
    fn gpu_reset_seen(&mut self) {
        self.resets_seen += 1;
    }
    fn recover(&mut self, stall: &Stall, packages: Vec<String>) {
        self.call("recover".into());
        self.recovered.push((stall.restart, packages));
    }
    fn blank_frames(&mut self) -> Vec<(i32, bool)> {
        self.call("blank_frames".into());
        self.blank.clone()
    }
    fn watch_blank_frames(&mut self, tasks: &[i32]) {
        self.call("watch_blank_frames".into());
        self.watched = tasks.to_vec();
    }
    fn start_cover_events(&mut self) -> Result<(), String> {
        self.call("start_cover_events".into());
        self.hearing = true;
        Ok(())
    }
    fn stop_cover_events(&mut self) {
        self.call("stop_cover_events".into());
        self.hearing = false;
    }
    fn covered_windows(&mut self) -> BTreeSet<i32> {
        self.call("covered_windows".into());
        self.covered.clone()
    }
    fn desktop_monitors(&mut self) -> Vec<DesktopMonitor> {
        self.call("desktop_monitors".into());
        self.monitors.clone()
    }
    fn caption_band_at(&mut self, dpi: u32) -> CaptionBand {
        self.call(format!("caption_band_at {dpi}"));
        CaptionBand {
            height: dpi / 2,
            start_width: dpi,
            end_width: dpi,
            app_drawn_height: 0,
        }
    }
    fn records(&mut self) -> Option<()> {
        self.call("records".into());
        Some(())
    }
    fn remembered_monitor(&mut self, _records: &(), package: &str) -> Option<String> {
        self.call(format!("remembered_monitor {package}"));
        self.last_monitor.get(package).cloned()
    }
    fn remembered_closed_size(&mut self, _records: &(), package: &str) -> Option<ClosedSize> {
        self.call(format!("remembered_closed_size {package}"));
        None
    }
    fn remember_closed_size(
        &mut self,
        _records: &(),
        package: &str,
        closed: ClosedSize,
    ) -> Result<(), String> {
        if self.refuse_remember {
            return Err("the folder cannot be written".into());
        }
        self.remembered.push((package.to_string(), closed));
        Ok(())
    }
    fn focus(&mut self, focus: &Focus) {
        self.call("focus".into());
        self.focus.push(*focus);
    }
    fn focused(&mut self, any: bool) {
        self.fronts.push(any);
    }
    fn windows_shown(&mut self, _shown: bool) {}
    fn note_windows(&mut self) {}
    fn trace_resized(&mut self, task_id: i32, _size: (u32, u32)) {
        self.call(format!("trace_resized {task_id}"));
    }
    fn sized(&mut self, task_id: i32, size: (u32, u32), _requests: &[TaskRequest]) {
        self.call(format!("sized {task_id}"));
        self.sized.push((task_id, size));
    }

    fn own_host(&mut self, _package: &str) -> Option<(HostId, Self::Link)> {
        None
    }

    fn programs_take_app_names(&self) -> bool {
        true
    }

    fn opened_dpi(&mut self, _window: i32) -> Option<u32> {
        None
    }

    fn knows_opening_monitor(&self) -> bool {
        true
    }

    fn app_changed(&mut self, _app: &Self::App) {}
}

const PACKAGE: &str = "com.example.notes";
const CLOCK: &str = "com.example.clock";
const HOST: HostId = HostId(1);
const OTHER: HostId = HostId(2);

/// A crash of a window program: an access violation.
const CRASH: u32 = 0xC000_0005;

fn app_of(package: &str) -> AppInfo {
    AppInfo {
        package_name: package.into(),
        label: "Notes".into(),
        ..AppInfo::default()
    }
}

fn app() -> AppInfo {
    app_of(PACKAGE)
}

fn task_of(task_id: i32, package: &str) -> Task {
    Task {
        task_id,
        package_name: package.into(),
        label: "Notes".into(),
        bounds: Bounds {
            left: 0,
            top: 0,
            right: 400,
            bottom: 600,
        },
        density_dpi: 262,
        ..Task::default()
    }
}

fn task(task_id: i32) -> Task {
    task_of(task_id, PACKAGE)
}

/// One event, and the loop's wake after it, as the platform's loop does.
fn step(manager: &mut Manager<Fake>, event: ManagerEvent<(), AppInfo, PinShortcutRequest>) {
    manager.handle(event);
    manager.after_wake();
}

fn task_event(manager: &mut Manager<Fake>, event: TaskEvent) {
    step(manager, ManagerEvent::Task(Box::new(event)));
}

fn attach(manager: &mut Manager<Fake>, host: HostId, package: &str) {
    let attached = ManagerEvent::Attached {
        host,
        link: (),
        package: package.into(),
        launch: false,
        shortcut: String::new(),
    };
    step(manager, attached);
}

/// Opens `task` of `package` in a window host attached on `host`, its frames on `display`.
fn open(manager: &mut Manager<Fake>, host: HostId, task: Task, display: u32) {
    let package = task.package_name.clone();
    let task_id = task.task_id;
    task_event(manager, TaskEvent::App(app_of(&package)));
    task_event(manager, TaskEvent::Updated(task));
    attach(manager, host, &package);
    task_event(
        manager,
        TaskEvent::Frames {
            task_id,
            display_id: display,
        },
    );
}

/// A manager on `fake` with task 7 open in an attached window host, its frames on display 3.
fn with_window_on(fake: Fake) -> Manager<Fake> {
    let mut manager = Manager::new(fake);
    open(&mut manager, HOST, task(7), 3);
    manager
}

fn with_window() -> Manager<Fake> {
    with_window_on(Fake::new())
}

fn report_from(manager: &mut Manager<Fake>, host: HostId, report: FromHost) {
    step(manager, ManagerEvent::Report { host, report });
}

fn report(manager: &mut Manager<Fake>, report: FromHost) {
    report_from(manager, HOST, report);
}

fn gone(manager: &mut Manager<Fake>, host: HostId, exit: Option<u32>) {
    step(manager, ManagerEvent::Gone { host, exit });
}

fn asked(manager: &Manager<Fake>, request: &TaskRequest) -> bool {
    manager.platform().requests.contains(request)
}

fn times_asked(manager: &Manager<Fake>, request: &TaskRequest) -> usize {
    manager
        .platform()
        .requests
        .iter()
        .filter(|asked| *asked == request)
        .count()
}

fn logged(manager: &Manager<Fake>, line: &str) -> bool {
    manager
        .platform()
        .calls
        .iter()
        .any(|call| call.starts_with("log: ") && call.contains(line))
}

fn later(manager: &mut Manager<Fake>, seconds: u64) {
    let clock = manager.platform().clock.expect("set");
    manager.platform_mut().clock = Some(clock + Duration::from_secs(seconds));
}

/// Whether `calls` holds calls starting with each of `expected`, in that order.
fn in_order(calls: &[String], expected: &[&str]) -> bool {
    let mut at = 0;
    for want in expected {
        match calls[at..].iter().position(|call| call.starts_with(want)) {
            Some(found) => at += found + 1,
            None => return false,
        }
    }
    true
}

fn shows_sent(manager: &Manager<Fake>, task_id: i32) -> usize {
    manager
        .platform()
        .sent
        .iter()
        .filter(
            |(_, message)| matches!(message, ToHost::Show { task_id: id, .. } if *id == task_id),
        )
        .count()
}

/// The GPU is reset now: the renderer made its device again, and the manager looks.
fn gpu_reset(manager: &mut Manager<Fake>) {
    manager.platform_mut().renderer += 1;
    manager.tick();
}

#[test]
fn fr3_a_task_opens_its_window_in_its_apps_own_window_host() {
    let manager = with_window();
    assert_eq!(manager.platform().started, vec![PACKAGE.to_string()]);
    let shown =
        manager.platform().sent.iter().any(|(host, message)| {
            *host == HOST && matches!(message, ToHost::Show { task_id: 7, .. })
        });
    assert!(shown);
    assert_eq!(manager.windows(), vec![7]);
    assert_eq!(manager.platform().listed, vec![7]);
}

#[test]
fn fr3_the_tasks_frames_go_to_its_window_and_no_other_display_is_shown() {
    let manager = with_window();
    let route = Route {
        display_id: 3,
        window: 7,
        task_id: 7,
        host: Some(HOST),
    };
    assert_eq!(manager.platform().routes, vec![route]);
}

#[test]
fn fr3_closing_the_window_asks_android_to_end_the_task() {
    let mut manager = with_window();
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert!(asked(&manager, &TaskRequest::Close { task_id: 7 }));
    assert!(manager.platform().routes.is_empty());
}

#[test]
fn fr3_a_closed_windows_frames_and_focus_go_before_the_window_host_is_told() {
    let mut manager = with_window();
    manager.platform_mut().calls.clear();
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert!(in_order(
        &manager.platform().calls,
        &["focus", "close_frames 7", "send 1 Close 7"]
    ));
}

#[test]
fn fr3_closing_the_last_window_ends_its_window_program() {
    let mut manager = with_window();
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert_eq!(manager.platform().disconnected, vec![HOST]);
    assert!(logged(
        &manager,
        "closing an app window program: com.example.notes has no window left"
    ));
    assert!(manager.platform().frames_closed.contains(&7));
    assert!(!manager.platform().connected.contains(&HOST));
}

#[test]
fn fr3_a_window_that_opens_focused_may_come_to_the_front_and_gets_its_first_frames() {
    let mut manager = Manager::new(Fake::new());
    task_event(&mut manager, TaskEvent::App(app()));
    let focused = Task {
        focused: true,
        ..task(7)
    };
    task_event(&mut manager, TaskEvent::Updated(focused));
    manager.platform_mut().calls.clear();
    attach(&mut manager, HOST, PACKAGE);
    assert!(in_order(
        &manager.platform().calls,
        &[
            "give_foreground 1",
            "open_frames 1 7",
            "send 1 Show 7",
            "hand_over_frames 1 7"
        ]
    ));
}

#[test]
fn fr3_a_window_that_opens_in_the_background_does_not_take_the_front() {
    let mut manager = Manager::new(Fake::new());
    task_event(&mut manager, TaskEvent::App(app()));
    task_event(&mut manager, TaskEvent::Updated(task(7)));
    manager.platform_mut().calls.clear();
    attach(&mut manager, HOST, PACKAGE);
    let calls = &manager.platform().calls;
    assert!(!calls.iter().any(|call| call.starts_with("give_foreground")));
    assert!(in_order(
        calls,
        &["open_frames 1 7", "send 1 Show 7", "hand_over_frames 1 7"]
    ));
}

#[test]
fn fr4_a_resized_window_resizes_its_task() {
    let mut manager = with_window();
    manager.platform_mut().calls.clear();
    let resized = FromHost::Resized {
        task_id: 7,
        width: 800,
        height: 500,
    };
    report(&mut manager, resized);
    let resizes = manager.platform().requests.iter().any(|request| {
        matches!(
            request,
            TaskRequest::Resize {
                task_id: 7,
                width: 800,
                height: 500,
                ..
            }
        )
    });
    assert!(resizes);
    assert_eq!(manager.platform().sized, vec![(7, (800, 500))]);
    assert!(in_order(
        &manager.platform().calls,
        &["trace_resized 7", "sized 7"]
    ));
}

#[test]
fn fr4_a_window_on_a_monitor_of_another_scale_tells_its_task() {
    let mut manager = with_window();
    let before = manager.platform().requests.len() + manager.platform().sent.len();
    report(
        &mut manager,
        FromHost::Dpi {
            task_id: 7,
            dpi: 96,
        },
    );
    let after = manager.platform().requests.len() + manager.platform().sent.len();
    assert!(
        after > before,
        "the new scale reaches the task or its window"
    );
}

#[test]
fn fr4_the_end_of_a_drag_that_resized_the_task_asks_once_more() {
    let mut manager = with_window();
    report(
        &mut manager,
        FromHost::Dragging {
            task_id: 7,
            dragging: true,
        },
    );
    let resized = FromHost::Resized {
        task_id: 7,
        width: 800,
        height: 500,
    };
    report(&mut manager, resized);
    let during = manager.platform().requests.len();
    report(
        &mut manager,
        FromHost::Dragging {
            task_id: 7,
            dragging: false,
        },
    );
    assert!(manager.platform().requests.len() > during);
}

#[test]
fn fr4_the_first_frame_of_a_snapped_windows_size_reconfigures_its_task_without_waiting_for_a_look()
{
    use crate::compositor::resize_queue::DrawnFrames;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let mut manager = with_window();
    let drawn = DrawnFrames::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&wakes);
    manager.watch_frames(drawn.clone(), move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let task = task(7);
    let bounds = task.bounds;
    drawn.frame_drawn(
        7,
        (
            (bounds.right - bounds.left) as u32,
            (bounds.bottom - bounds.top) as u32,
        ),
    );
    let snapped = FromHost::Resized {
        task_id: 7,
        width: 800,
        height: 500,
    };
    report(&mut manager, snapped);
    let taken = Task {
        bounds: Bounds {
            right: bounds.left + 800,
            bottom: bounds.top + 500,
            ..bounds
        },
        ..task
    };
    task_event(&mut manager, TaskEvent::Updated(taken));
    let end = TaskRequest::Resize {
        task_id: 7,
        width: 800,
        height: 500,
        live: false,
    };
    assert!(!asked(&manager, &end), "the app has not drawn the size yet");
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    // The frame wakes the loop, which the clock has not moved for.
    drawn.frame_drawn(7, (800, 500));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    step(&mut manager, ManagerEvent::Look);
    assert_eq!(times_asked(&manager, &end), 1);
    step(&mut manager, ManagerEvent::Look);
    assert_eq!(times_asked(&manager, &end), 1);
}

#[test]
fn fr4_a_held_window_says_so_in_the_log_both_ways() {
    let mut manager = with_window();
    report(
        &mut manager,
        FromHost::Held {
            task_id: 7,
            held: true,
        },
    );
    assert!(logged(
        &manager,
        "task 7: its window keeps the size the desktop gave it"
    ));
    report(
        &mut manager,
        FromHost::Held {
            task_id: 7,
            held: false,
        },
    );
    assert!(logged(
        &manager,
        "task 7: its window takes its frames' size again"
    ));
}

#[test]
fn fr4_the_room_a_window_has_is_kept_for_later_and_asks_nothing_now() {
    let mut manager = with_window();
    let requests = manager.platform().requests.len();
    let sent = manager.platform().sent.len();
    let room = FromHost::Room {
        task_id: 7,
        width: 1920,
        height: 1000,
    };
    report(&mut manager, room);
    assert_eq!(manager.platform().requests.len(), requests);
    assert_eq!(manager.platform().sent.len(), sent);
}

#[test]
fn l_fr4_what_an_app_asks_of_its_window_goes_to_the_window_once() {
    use dsx_window::window_words::{WindowCall, WindowWord};
    let word = WindowWord::Call(WindowCall::Move);
    let mut manager = with_window();
    manager.handle(ManagerEvent::Word {
        task_id: 7,
        word: word.clone(),
    });
    let of = |task_id| ToHost::Word {
        task_id,
        word: word.clone(),
    };
    let sent = |manager: &Manager<Fake>, task_id| {
        let message = of(task_id);
        let sent = &manager.platform().sent;
        sent.iter().filter(|(_, sent)| *sent == message).count()
    };
    assert_eq!(sent(&manager, 7), 1);
    // A task without a window has nobody to ask.
    manager.handle(ManagerEvent::Word {
        task_id: 99,
        word: word.clone(),
    });
    assert_eq!(sent(&manager, 99), 0);
}

#[test]
fn l_fr4_the_place_of_a_window_that_says_it_reaches_the_guest() {
    let mut manager = with_window();
    let place = dsx_window::window_words::WindowPlace {
        left: 100,
        top: 50,
        width: 640,
        height: 480,
        maximized: true,
        ..Default::default()
    };
    report(&mut manager, FromHost::Placed { task_id: 7, place });
    assert!(asked(
        &manager,
        &TaskRequest::WindowPlaced { task_id: 7, place }
    ));
}

/// Android is told a task's size and nothing of where its window is, nor which is the active
/// one, as in 1.0.0.
#[test]
fn fr4_androids_windows_never_say_where_they_are() {
    const FOLLOWS: bool = crate::GUEST_MODEL.follows_windows;
    assert!(!std::hint::black_box(FOLLOWS));
    let mut manager = with_window();
    report(
        &mut manager,
        FromHost::Focus {
            task_id: 7,
            focused: true,
        },
    );
    assert!(!(manager.platform().requests.iter())
        .any(|request| matches!(request, TaskRequest::ActiveWindow { .. })));
}

/// Android takes characters and key events, and F11 is the window's, as in 1.0.0.
#[test]
fn fr16_androids_windows_send_characters_and_key_events_not_places() {
    const BY_PLACE: bool = crate::GUEST_MODEL.types_itself;
    assert!(!std::hint::black_box(BY_PLACE));
}

/// The user's close closes an Android window at once, as in 1.0.0.
#[test]
fn fr3_androids_apps_are_not_asked_whether_their_window_may_close() {
    const ASKED: bool = crate::GUEST_MODEL.apps_decide_to_close;
    assert!(!std::hint::black_box(ASKED));
}

/// Every item of 1.0.0 is in Android's window menu, and the key map's.
#[test]
fn fr22_androids_windows_offer_the_whole_window_menu() {
    use crate::compositor::window_menu::GuestMenu;
    assert_eq!(crate::GUEST_MODEL.menu, GuestMenu::WHOLE);
}

#[test]
fn fr10_a_minimized_window_lets_android_sleep_and_keeps_its_frames_where_the_platform_wants_them() {
    let mut manager = with_window();
    let hidden = FromHost::Shown {
        task_id: 7,
        shown: false,
    };
    report(&mut manager, hidden);
    assert!(asked(&manager, &TaskRequest::WindowsShown { shown: false }));
    assert_eq!(manager.platform().routes.len(), 1, "the frames go on");
    let shown = FromHost::Shown {
        task_id: 7,
        shown: true,
    };
    report(&mut manager, shown);
    let last = manager.platform().requests.last();
    assert_eq!(last, Some(&TaskRequest::WindowsShown { shown: true }));
    assert_eq!(manager.platform().routes.len(), 1);
}

#[test]
fn fr10_a_minimized_window_releases_its_frames_and_lets_android_sleep() {
    let fake = Fake {
        drops_minimized: true,
        ..Fake::new()
    };
    let mut manager = with_window_on(fake);
    let hidden = FromHost::Shown {
        task_id: 7,
        shown: false,
    };
    report(&mut manager, hidden);
    assert!(manager.platform().routes.is_empty());
    assert!(asked(&manager, &TaskRequest::WindowsShown { shown: false }));
    let shown = FromHost::Shown {
        task_id: 7,
        shown: true,
    };
    report(&mut manager, shown);
    assert_eq!(manager.platform().routes.len(), 1);
    let last = manager.platform().requests.last();
    assert_eq!(last, Some(&TaskRequest::WindowsShown { shown: true }));
}

/// A manager whose platform gives a minimized window's frames up, or keeps them, with task 7's
/// window minimized.
fn with_minimized_window(drops_minimized: bool) -> Manager<Fake> {
    let fake = Fake {
        drops_minimized,
        ..Fake::new()
    };
    let mut manager = with_window_on(fake);
    minimize(&mut manager);
    manager
}

fn minimize(manager: &mut Manager<Fake>) {
    let hidden = FromHost::Shown {
        task_id: 7,
        shown: false,
    };
    report(manager, hidden);
}

/// The service asks for the picture `capture_id` of task 7, or says something else of it.
fn picture(manager: &mut Manager<Fake>, capture_id: u64, ask: CaptureAsk) {
    let event = TaskEvent::CaptureFrame {
        task_id: 7,
        capture_id,
        ask,
    };
    task_event(manager, event);
}

/// The window host gives the picture `capture_id` of task 7.
fn captured(manager: &mut Manager<Fake>, capture_id: u64) {
    let capture = FrameCapture::of(capture_id, (4, 2), (1, 1), true, || Ok(vec![1]));
    let captured = FromHost::FrameCaptured {
        task_id: 7,
        capture,
    };
    report(manager, captured);
}

/// What the window hosts were asked of pictures, in order.
fn pictures_asked(manager: &Manager<Fake>) -> Vec<(u64, WindowPicture)> {
    manager
        .platform()
        .sent
        .iter()
        .filter_map(|(_, message)| match message {
            ToHost::Capture {
                capture_id,
                picture,
                ..
            } => Some((*capture_id, *picture)),
            _ => None,
        })
        .collect()
}

#[test]
fn fr45_a_picture_of_a_minimized_window_is_of_a_frame_drawn_for_it() {
    for drops_minimized in [true, false] {
        let mut manager = with_minimized_window(drops_minimized);
        let kept = usize::from(!drops_minimized);
        assert_eq!(manager.platform().routes.len(), kept);
        manager.platform_mut().frames_asked.clear();
        picture(&mut manager, 40, CaptureAsk::Frame);
        assert_eq!(pictures_asked(&manager), [(40, WindowPicture::Next)]);
        // The app may be at rest: it is asked to draw once, when its window already waits for
        // the frame and the frame has a way there.
        let sent = manager.platform().sent.len();
        assert_eq!(manager.platform().frames_asked, [(7, 1, sent)]);
        captured(&mut manager, 40);
        let last = manager.platform().requests.last();
        assert!(
            matches!(last, Some(TaskRequest::AnswerCapture(answer)) if answer.capture_id == 40)
        );
        assert_eq!(manager.platform().routes.len(), kept, "nothing is held");
        assert_eq!(manager.platform().frames_asked.len(), 1);
    }
}

#[test]
fn fr45_a_shown_windows_picture_is_the_frame_it_shows() {
    let mut manager = with_window_on(Fake {
        drops_minimized: true,
        ..Fake::new()
    });
    manager.platform_mut().frames_asked.clear();
    // Covered by another window, or on another screen, it is still shown.
    manager.platform_mut().covered = [7].into();
    picture(&mut manager, 40, CaptureAsk::Frame);
    assert_eq!(pictures_asked(&manager), [(40, WindowPicture::Shown)]);
    assert!(manager.platform().frames_asked.is_empty());
}

#[test]
fn fr45_a_minimized_windows_frames_stop_with_the_last_picture_of_it() {
    let mut manager = with_minimized_window(true);
    picture(&mut manager, 40, CaptureAsk::Frame);
    picture(&mut manager, 41, CaptureAsk::Frame);
    captured(&mut manager, 40);
    assert_eq!(manager.platform().routes.len(), 1, "the other still waits");
    // The service waits for it no longer.
    picture(&mut manager, 41, CaptureAsk::Ended);
    assert!(manager.platform().routes.is_empty());
    assert_eq!(
        pictures_asked(&manager).last(),
        Some(&(41, WindowPicture::Ended))
    );
    // Its scale alone needs no frame.
    picture(&mut manager, 42, CaptureAsk::Scale);
    assert!(manager.platform().routes.is_empty());
    assert_eq!(pictures_asked(&manager).len(), 3);
}

#[test]
fn fr45_a_minimized_windows_frames_stop_when_the_service_that_asked_is_gone() {
    let mut manager = with_minimized_window(true);
    picture(&mut manager, 40, CaptureAsk::Frame);
    let current = vec![
        TaskEvent::App(app()),
        TaskEvent::Updated(task(7)),
        TaskEvent::Frames {
            task_id: 7,
            display_id: 3,
        },
    ];
    step(&mut manager, ManagerEvent::Sync(current));
    assert_eq!(manager.windows(), [7]);
    assert!(manager.platform().routes.is_empty());
    assert_eq!(
        pictures_asked(&manager).last(),
        Some(&(40, WindowPicture::Ended))
    );
}

#[test]
fn fr45_a_picture_of_a_minimized_window_that_goes_is_answered_so() {
    let mut manager = with_minimized_window(true);
    picture(&mut manager, 40, CaptureAsk::Frame);
    task_event(&mut manager, TaskEvent::Removed { task_id: 7 });
    assert!(asked(
        &manager,
        &TaskRequest::AnswerCapture(FrameCapture::no_window(40))
    ));
    assert!(manager.platform().routes.is_empty());
}

#[test]
fn fr45_a_window_shown_again_while_its_picture_waits_keeps_its_frames() {
    let mut manager = with_minimized_window(true);
    picture(&mut manager, 40, CaptureAsk::Frame);
    let shown = FromHost::Shown {
        task_id: 7,
        shown: true,
    };
    report(&mut manager, shown);
    captured(&mut manager, 40);
    assert_eq!(manager.platform().routes.len(), 1);
    // Minimizing alone stops the frames, as before any picture.
    minimize(&mut manager);
    assert!(manager.platform().routes.is_empty());
}

#[test]
fn fr3_a_window_host_that_exits_ends_its_tasks() {
    let mut manager = with_window();
    gone(&mut manager, HOST, None);
    assert!(asked(&manager, &TaskRequest::Close { task_id: 7 }));
    assert!(manager.platform().routes.is_empty());
    assert!(logged(
        &manager,
        "a window program ended with task windows [7] open; they close, and Android ends \
         their tasks"
    ));
    assert!(!manager.platform().connected.contains(&HOST));
}

#[test]
fn fr3_a_window_program_that_ended_by_itself_closes_its_windows() {
    let mut manager = with_window();
    gone(&mut manager, HOST, Some(0));
    assert!(asked(&manager, &TaskRequest::Close { task_id: 7 }));
    assert_eq!(manager.platform().started.len(), 1, "nothing starts again");
}

#[test]
fn nfr5_a_window_program_that_crashed_starts_again_with_its_windows_and_their_tasks_go_on() {
    let mut manager = with_window();
    report(
        &mut manager,
        FromHost::Focus {
            task_id: 7,
            focused: true,
        },
    );
    gone(&mut manager, HOST, Some(CRASH));
    assert!(!asked(&manager, &TaskRequest::Close { task_id: 7 }));
    assert_eq!(
        manager.platform().started,
        vec![PACKAGE.to_string(), PACKAGE.to_string()]
    );
    assert!(logged(
        &manager,
        "com.example.notes's window program crashed with task windows [7] open; it starts \
         again with them, and their tasks go on"
    ));
    assert!(manager.platform().frames_closed.contains(&7));
    assert_eq!(manager.platform().ended, vec![PACKAGE.to_string()]);
    // The new window is not the active window until the user picks it.
    assert_eq!(manager.platform().fronts.last(), Some(&false));
    // Its window opens in the new program once it connects.
    attach(&mut manager, OTHER, PACKAGE);
    assert!(manager.platform().sent.iter().any(
        |(host, message)| *host == OTHER && matches!(message, ToHost::Show { task_id: 7, .. })
    ));
    assert_eq!(manager.windows(), vec![7]);
}

#[test]
fn nfr5_a_window_program_that_crashes_too_often_closes_its_windows() {
    let mut manager = with_window();
    // Three crashes in a row start it again.
    for round in 0..3u64 {
        gone(&mut manager, HostId(1 + round), Some(CRASH));
        assert!(!asked(&manager, &TaskRequest::Close { task_id: 7 }));
        attach(&mut manager, HostId(2 + round), PACKAGE);
    }
    assert_eq!(manager.platform().started.len(), 4);
    // The fourth, so soon after, closes its windows.
    gone(&mut manager, HostId(4), Some(CRASH));
    assert!(logged(
        &manager,
        "the window program crashed too often of late to start it again; its windows close"
    ));
    assert!(asked(&manager, &TaskRequest::Close { task_id: 7 }));
    assert_eq!(manager.platform().started.len(), 4);
}

#[test]
fn nfr5_the_platform_says_which_end_of_a_window_program_is_a_crash() {
    // A platform whose programs say a crash their own way: here, by the status 11.
    let fake = Fake {
        crash_meaning: Some(|exit| exit == 11),
        ..Fake::new()
    };
    let mut manager = with_window_on(fake);
    gone(&mut manager, HOST, Some(11));
    assert!(!asked(&manager, &TaskRequest::Close { task_id: 7 }));
    assert_eq!(manager.platform().started.len(), 2, "it starts again");
    attach(&mut manager, OTHER, PACKAGE);
    // What another platform calls a crash is not one here: the windows close.
    gone(&mut manager, OTHER, Some(CRASH));
    assert!(asked(&manager, &TaskRequest::Close { task_id: 7 }));
    assert_eq!(manager.platform().started.len(), 2);
}

#[test]
fn fr3_a_window_program_that_ended_is_made_again_and_its_file_let_go_once_none_runs() {
    let mut manager = with_window();
    // While its program is connected, an earlier program's exit leaves its file alone.
    step(
        &mut manager,
        ManagerEvent::ProgramExited {
            package: PACKAGE.into(),
        },
    );
    assert!(manager.platform().exited.is_empty());
    gone(&mut manager, HOST, Some(0));
    assert_eq!(manager.platform().ended, vec![PACKAGE.to_string()]);
    step(
        &mut manager,
        ManagerEvent::ProgramExited {
            package: PACKAGE.into(),
        },
    );
    assert_eq!(manager.platform().exited, vec![PACKAGE.to_string()]);
}

#[test]
fn nfr5_a_window_host_cannot_speak_of_another_apps_window() {
    let mut manager = with_window();
    report_from(&mut manager, HostId(99), FromHost::Closed { task_id: 7 });
    assert!(!asked(&manager, &TaskRequest::Close { task_id: 7 }));
    assert_eq!(manager.windows(), vec![7]);
}

#[test]
fn fr3_a_window_program_that_cannot_start_is_reported_and_left() {
    let fake = Fake {
        refuse_start: true,
        ..Fake::new()
    };
    let mut manager = Manager::new(fake);
    task_event(&mut manager, TaskEvent::App(app()));
    task_event(&mut manager, TaskEvent::Updated(task(7)));
    assert!(manager.platform().started.is_empty());
    assert!(manager.platform().routes.is_empty());
    assert_eq!(manager.platform().starting, 0);
    assert!(logged(
        &manager,
        "could not start com.example.notes's window program: no program"
    ));
}

#[test]
fn fr3_a_started_window_program_is_awaited_by_the_listener() {
    let manager = with_window();
    assert_eq!(manager.platform().starting, 1);
    assert!(in_order(
        &manager.platform().calls,
        &["start_host com.example.notes", "host_starting"]
    ));
}

#[test]
fn fr7_a_window_program_started_with_an_older_icon_still_opens_its_windows() {
    let fake = Fake {
        older_icon: true,
        ..Fake::new()
    };
    let manager = with_window_on(fake);
    assert_eq!(shows_sent(&manager, 7), 1);
    assert_eq!(manager.platform().starting, 1);
}

#[test]
fn fr3_opening_an_app_again_opens_its_window_that_never_showed() {
    let fake = Fake {
        refuse_start: true,
        ..Fake::new()
    };
    let mut manager = Manager::new(fake);
    task_event(&mut manager, TaskEvent::App(app()));
    task_event(&mut manager, TaskEvent::Updated(task(7)));
    assert!(manager.platform().started.is_empty());
    manager.platform_mut().refuse_start = false;
    task_event(
        &mut manager,
        TaskEvent::Launched {
            package_name: PACKAGE.into(),
        },
    );
    assert!(logged(
        &manager,
        "task 7's window never showed, as its window program could not start; its app was \
         opened again, so the window opens now"
    ));
    assert_eq!(manager.platform().started, vec![PACKAGE.to_string()]);
    attach(&mut manager, HOST, PACKAGE);
    assert_eq!(shows_sent(&manager, 7), 1);
}

#[test]
fn fr7_the_installed_apps_reach_the_platform() {
    let mut manager = Manager::new(Fake::new());
    task_event(&mut manager, TaskEvent::Installed(vec![app()]));
    assert_eq!(manager.platform().installed, vec![PACKAGE.to_string()]);
}

#[test]
fn fr7_an_apps_request_to_pin_a_shortcut_reaches_the_platform() {
    let mut manager = Manager::new(Fake::new());
    let request = PinShortcutRequest {
        request_id: 4,
        package_name: PACKAGE.into(),
        ..PinShortcutRequest::default()
    };
    task_event(&mut manager, TaskEvent::PinShortcut(request));
    assert_eq!(manager.platform().pins, vec![4]);
}

#[test]
fn fr30_focus_follows_the_active_task_window() {
    let mut manager = with_window();
    let focused = FromHost::Focus {
        task_id: 7,
        focused: true,
    };
    report(&mut manager, focused);
    assert_eq!(manager.platform().fronts, vec![true]);
    gone(&mut manager, HOST, None);
    assert_eq!(manager.platform().fronts, vec![true, false]);
}

#[test]
fn fr30_the_window_with_the_keyboard_focus_hears_the_controllers() {
    let mut manager = with_window();
    report(
        &mut manager,
        FromHost::Focus {
            task_id: 7,
            focused: true,
        },
    );
    assert_eq!(
        manager.platform().focus.last(),
        Some(&Focus {
            windows: 1,
            keyboard: Some((7, HOST)),
            kept: false,
        })
    );
    report(
        &mut manager,
        FromHost::Focus {
            task_id: 7,
            focused: false,
        },
    );
    assert_eq!(
        manager.platform().focus.last(),
        Some(&Focus {
            windows: 0,
            keyboard: None,
            kept: false,
        })
    );
    assert_eq!(manager.platform().fronts, vec![true, false]);
}

#[test]
fn fr30_an_app_that_keeps_its_focus_keeps_it_after_its_window_is_left() {
    let mut manager = with_window();
    let keeps = AppWindowSettings {
        package_name: PACKAGE.into(),
        keep_focus: true,
        ..AppWindowSettings::default()
    };
    step(
        &mut manager,
        ManagerEvent::AppWindows(AppWindows {
            apps: vec![keeps],
            defaults: Default::default(),
        }),
    );
    report(
        &mut manager,
        FromHost::Focus {
            task_id: 7,
            focused: true,
        },
    );
    report(
        &mut manager,
        FromHost::Focus {
            task_id: 7,
            focused: false,
        },
    );
    assert_eq!(
        manager.platform().focus.last(),
        Some(&Focus {
            windows: 0,
            keyboard: None,
            kept: true,
        })
    );
    // Once the window closes, nothing keeps the focus.
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert!(!manager.platform().focus.last().expect("told").kept);
}

#[test]
fn fr30_a_window_that_closes_is_no_longer_the_active_window() {
    let mut manager = with_window();
    report(
        &mut manager,
        FromHost::Focus {
            task_id: 7,
            focused: true,
        },
    );
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert_eq!(manager.platform().focus.last().map(|f| f.windows), Some(0));
    assert_eq!(manager.platform().fronts, vec![true, false]);
}

#[test]
fn fr22_the_window_menus_android_items_reach_android_and_the_settings() {
    use crate::tasks::AppSettingsPage;
    let mut manager = with_window();
    let chosen = |action| FromHost::MenuChosen { task_id: 7, action };
    report(&mut manager, chosen(MenuAction::AspectRatio));
    assert!(asked(
        &manager,
        &TaskRequest::OpenAppSettings {
            package_name: PACKAGE.into(),
            page: AppSettingsPage::AspectRatio,
        }
    ));
    report(&mut manager, chosen(MenuAction::OpenByDefault));
    assert!(asked(
        &manager,
        &TaskRequest::OpenAppSettings {
            package_name: PACKAGE.into(),
            page: AppSettingsPage::OpenByDefault,
        }
    ));
    report(&mut manager, chosen(MenuAction::AppInfo));
    assert_eq!(manager.platform().app_pages, vec![PACKAGE.to_string()]);
    // The app does not support several windows, so its menu never offers New Window.
    report(&mut manager, chosen(MenuAction::NewWindow));
    assert!(!asked(
        &manager,
        &TaskRequest::NewWindow {
            package_name: PACKAGE.into()
        }
    ));
}

#[test]
fn fr22_new_window_opens_another_task_of_an_app_with_several_windows() {
    let mut manager = with_window();
    let several = AppInfo {
        multiple_windows: true,
        ..app()
    };
    task_event(&mut manager, TaskEvent::App(several));
    let offered =
        manager.platform().sent.iter().any(|(host, message)| {
            *host == HOST && *message == ToHost::AppMenu { new_window: true }
        });
    assert!(offered);
    let chosen = FromHost::MenuChosen {
        task_id: 7,
        action: MenuAction::NewWindow,
    };
    report(&mut manager, chosen);
    assert!(asked(
        &manager,
        &TaskRequest::NewWindow {
            package_name: PACKAGE.into()
        }
    ));
}

#[test]
fn fr22_the_windows_title_bar_band_reaches_the_guest() {
    let mut manager = with_window();
    let band = CaptionBand {
        height: 56,
        start_width: 154,
        end_width: 0,
        app_drawn_height: 0,
    };
    report(&mut manager, FromHost::Caption { task_id: 7, band });
    assert!(asked(
        &manager,
        &TaskRequest::SetCaption {
            task_id: 7,
            height: 56,
            start_width: 154,
            end_width: 0,
            app_drawn_height: 0,
        }
    ));
}

#[test]
fn fr22_a_change_of_the_monitors_reads_the_title_bar_band_of_each_again() {
    let mut manager = with_window();
    let monitor = |id: &str, dpi| DesktopMonitor {
        id: id.into(),
        dpi,
        main: id == "main",
        work: (0, 0, 1920, 1040),
    };
    manager.platform_mut().monitors = vec![monitor("main", 96), monitor("side", 144)];
    manager.platform_mut().calls.clear();
    step(&mut manager, ManagerEvent::MonitorsChanged);
    assert!(in_order(
        &manager.platform().calls,
        &[
            "desktop_monitors",
            "caption_band_at 96",
            "caption_band_at 144"
        ]
    ));
}

#[test]
fn fr24_the_media_buttons_follow_the_apps_media_session_and_reach_it() {
    let mut manager = with_window();
    let media = MediaButtons {
        playing: false,
        play: true,
        ..MediaButtons::default()
    };
    step(
        &mut manager,
        ManagerEvent::Media {
            package: PACKAGE.into(),
            media: Some(media),
        },
    );
    assert!(manager.platform().sent.iter().any(|(host, message)| {
        *host == HOST && *message == ToHost::AppMedia { media: Some(media) }
    }));
    let pressed = FromHost::MediaButton {
        task_id: 7,
        button: MediaButton::Play,
    };
    report(&mut manager, pressed.clone());
    assert_eq!(
        manager.platform().media,
        vec![(PACKAGE.to_string(), MediaButton::Play.command())]
    );
    // A button the session does not allow now reaches nothing.
    let pause = FromHost::MediaButton {
        task_id: 7,
        button: MediaButton::Pause,
    };
    report(&mut manager, pause);
    assert_eq!(manager.platform().media.len(), 1);
    // Once the media controls have ended, the press is lost and the log says so.
    manager.platform_mut().media_gone = true;
    report(&mut manager, pressed);
    assert!(logged(
        &manager,
        "the media controls have ended; a media button does not reach Android"
    ));
}

#[test]
fn fr4_the_keys_a_window_took_answer_the_press() {
    let mut manager = with_window();
    let answered = FromHost::KeysAnswered {
        task_id: 7,
        press_id: 5,
        outcome: KeysOutcome::EditorOpen,
    };
    report(&mut manager, answered);
    assert!(asked(
        &manager,
        &TaskRequest::AnswerKeys {
            press_id: 5,
            outcome: KeysOutcome::EditorOpen,
        }
    ));
}

#[test]
fn nfr5_requests_stop_at_the_first_that_does_not_reach_android() {
    let mut manager = with_window();
    let before = manager.platform().requests.len();
    manager.platform_mut().tried = 0;
    manager.platform_mut().requests_reach = Some(1);
    manager.request(vec![
        TaskRequest::Close { task_id: 1 },
        TaskRequest::Close { task_id: 2 },
        TaskRequest::Close { task_id: 3 },
    ]);
    assert_eq!(manager.platform().tried, 2, "the third is not tried");
    assert_eq!(manager.platform().requests.len(), before + 1);
    let failures = manager
        .platform()
        .calls
        .iter()
        .filter(|call| call.contains("the request thread has ended"))
        .count();
    assert_eq!(failures, 1);
}

#[test]
fn fr10_a_new_watch_tells_android_again_whether_a_window_is_shown() {
    let mut manager = with_window();
    let shown = TaskRequest::WindowsShown { shown: true };
    assert_eq!(times_asked(&manager, &shown), 1);
    let current = vec![
        TaskEvent::App(app()),
        TaskEvent::Updated(task(7)),
        TaskEvent::Frames {
            task_id: 7,
            display_id: 3,
        },
    ];
    step(&mut manager, ManagerEvent::Sync(current));
    assert_eq!(times_asked(&manager, &shown), 2);
    assert_eq!(manager.windows(), vec![7]);
}

#[test]
fn fr3_android_out_of_reach_closes_every_window() {
    let mut manager = with_window();
    step(&mut manager, ManagerEvent::Lost);
    assert!(manager
        .platform()
        .sent
        .iter()
        .any(|(host, message)| *host == HOST && *message == ToHost::Close { task_id: 7 }));
    assert!(manager.windows().is_empty());
    assert!(manager.platform().routes.is_empty());
}

#[test]
fn fr3_a_close_that_did_not_reach_android_opens_the_window_again() {
    let mut manager = with_window();
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert_eq!(manager.platform().started.len(), 1);
    step(&mut manager, ManagerEvent::CloseFailed(7));
    assert!(logged(
        &manager,
        "the request to end task 7 did not reach Android; its window opens again"
    ));
    assert_eq!(manager.platform().started.len(), 2);
    assert_eq!(manager.windows(), vec![7]);
}

#[test]
fn nfr1_a_request_from_outside_the_windows_goes_out_as_it_is() {
    let mut manager = with_window();
    let request = TaskRequest::GraphicsWaits {
        process_ids: vec![40],
    };
    step(&mut manager, ManagerEvent::Ask(request.clone()));
    assert_eq!(times_asked(&manager, &request), 1);
    assert_eq!(manager.windows(), vec![7]);
}

#[test]
fn fr10_covered_windows_tell_android_which_tasks_the_user_sees() {
    let mut manager = with_window();
    // The desktop's window events are heard once a task window exists.
    assert!(manager.platform().hearing);
    manager.platform_mut().covered = BTreeSet::from([7]);
    manager.platform_mut().requests.clear();
    // The first look after a change reads the desktop, at most once a second.
    later(&mut manager, 1);
    manager.tick();
    assert!(manager
        .platform()
        .calls
        .iter()
        .any(|call| call == "covered_windows"));
    assert!(
        !asked(&manager, &TaskRequest::TasksShown { task_ids: vec![] }),
        "not covered long enough yet"
    );
    // Covered long enough, without the desktop being read again.
    later(&mut manager, 2);
    manager.platform_mut().calls.clear();
    manager.tick();
    assert!(!manager
        .platform()
        .calls
        .iter()
        .any(|call| call == "covered_windows"));
    assert!(asked(
        &manager,
        &TaskRequest::TasksShown { task_ids: vec![] }
    ));
    assert!(logged(
        &manager,
        "the user can see task windows [] of [7]; covered or on another desktop: {7}"
    ));
    // A covered window still counts as shown for Android's sleep.
    assert!(!asked(
        &manager,
        &TaskRequest::WindowsShown { shown: false }
    ));
}

#[test]
fn fr10_the_desktops_window_events_are_heard_only_while_a_task_window_exists() {
    let mut manager = Manager::new(Fake::new());
    manager.after_wake();
    assert!(!manager.platform().hearing);
    open(&mut manager, HOST, task(7), 3);
    assert!(manager.platform().hearing);
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert!(!manager.platform().hearing);
}

#[test]
fn nfr5_a_window_that_stayed_one_colour_after_a_restart_closes() {
    let mut manager = with_window();
    manager.platform_mut().blank = vec![(7, true)];
    later(&mut manager, 1);
    manager.tick();
    assert_eq!(manager.platform().watched, vec![7]);
    assert!(!asked(&manager, &TaskRequest::Close { task_id: 7 }));
    later(&mut manager, 8);
    manager.tick();
    assert!(logged(
        &manager,
        "task 7's window has shown one colour since the window manager started"
    ));
    assert!(asked(&manager, &TaskRequest::Close { task_id: 7 }));
}

#[test]
fn fr4_the_size_a_window_closed_at_is_remembered_for_its_apps_next_window() {
    let mut manager = with_window();
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert_eq!(
        manager.platform().remembered,
        vec![(
            PACKAGE.to_string(),
            ClosedSize {
                size: (400, 600),
                density: 262,
            }
        )]
    );
}

#[test]
fn fr4_a_size_that_cannot_be_remembered_is_logged() {
    let fake = Fake {
        refuse_remember: true,
        ..Fake::new()
    };
    let mut manager = with_window_on(fake);
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert!(logged(
        &manager,
        "the size com.example.notes's window closed at: the folder cannot be written"
    ));
}

#[test]
fn fr4_a_new_tasks_window_opens_on_the_monitor_its_apps_last_window_closed_on() {
    let mut manager = Manager::new(Fake::new());
    manager
        .platform_mut()
        .last_monitor
        .insert(PACKAGE.into(), "side".into());
    task_event(&mut manager, TaskEvent::App(app()));
    manager.platform_mut().calls.clear();
    let current = vec![TaskEvent::Updated(task(7)), TaskEvent::Updated(task(8))];
    step(&mut manager, ManagerEvent::Sync(current));
    let calls = &manager.platform().calls;
    // The monitors are read once for all the new tasks.
    assert_eq!(calls.iter().filter(|c| *c == "desktop_monitors").count(), 1);
    assert!(in_order(
        calls,
        &[
            "records",
            "desktop_monitors",
            "remembered_monitor com.example.notes",
            "remembered_closed_size com.example.notes",
            "remembered_monitor com.example.notes",
            "remembered_closed_size com.example.notes",
        ]
    ));
    // A task that has a window already is not placed again.
    manager.platform_mut().calls.clear();
    task_event(&mut manager, TaskEvent::Updated(task(7)));
    assert!(!manager
        .platform()
        .calls
        .iter()
        .any(|call| call.starts_with("remembered_monitor")));
}

#[test]
fn nfr5_a_task_that_ends_after_a_gpu_reset_keeps_its_window_and_its_app_comes_back_into_it() {
    let mut manager = with_window();
    gpu_reset(&mut manager);
    assert_eq!(manager.platform().resets_seen, 1);
    task_event(&mut manager, TaskEvent::Removed { task_id: 7 });
    // The app starts again; its window stays, in the window host it was in.
    assert!(asked(
        &manager,
        &TaskRequest::Launch {
            package_name: PACKAGE.into()
        }
    ));
    let closed = manager
        .platform()
        .sent
        .iter()
        .any(|(_, message)| matches!(message, ToHost::Close { .. }));
    assert!(!closed, "the window is not closed");
    // The app's new task takes the window over, and its frames go to it.
    task_event(&mut manager, TaskEvent::Updated(task(9)));
    // The window host is told, so the window's own input goes to the new task.
    assert!(manager.platform().sent.iter().any(|(host, message)| {
        *host == HOST
            && *message
                == ToHost::ShownTask {
                    task_id: 7,
                    shown_task_id: 9,
                }
    }));
    let frames = TaskEvent::Frames {
        task_id: 9,
        display_id: 5,
    };
    task_event(&mut manager, frames);
    assert_eq!(
        manager.platform().routes,
        vec![Route {
            display_id: 5,
            window: 7,
            task_id: 9,
            host: Some(HOST),
        }]
    );
    // What the window reports reaches the new task.
    report(&mut manager, FromHost::Closed { task_id: 7 });
    assert!(asked(&manager, &TaskRequest::Close { task_id: 9 }));
}

#[test]
fn nfr5_no_frame_after_a_gpu_reset_restarts_android_with_the_apps_that_had_windows() {
    let mut manager = with_window();
    manager.platform_mut().frames = 40;
    gpu_reset(&mut manager);
    later(&mut manager, 10);
    manager.tick();
    assert!(manager.platform().recovered.is_empty());
    later(&mut manager, 21);
    manager.tick();
    assert_eq!(
        manager.platform().recovered,
        vec![(true, vec![PACKAGE.to_string()])]
    );
    // Once only.
    later(&mut manager, 59);
    manager.tick();
    assert_eq!(manager.platform().recovered.len(), 1);
}

#[test]
fn nfr5_a_frame_after_a_gpu_reset_restarts_nothing() {
    let mut manager = with_window();
    gpu_reset(&mut manager);
    later(&mut manager, 5);
    manager.tick();
    manager.platform_mut().frames += 1;
    later(&mut manager, 5);
    manager.tick();
    later(&mut manager, 50);
    manager.tick();
    assert!(manager.platform().recovered.is_empty());
}

#[test]
fn nfr5_a_reset_of_the_window_managers_own_device_is_a_gpu_reset_too() {
    let mut manager = with_window();
    manager.platform_mut().gpu += 1;
    manager.tick();
    assert_eq!(manager.platform().resets_seen, 1);
    // Nothing new: no second reset.
    manager.tick();
    assert_eq!(manager.platform().resets_seen, 1);
}

#[test]
fn nfr5_a_stall_lists_a_kept_windows_app_even_when_its_wait_ends_in_the_same_look() {
    let mut manager = Manager::new(Fake::new());
    open(&mut manager, HOST, task(7), 3);
    open(&mut manager, OTHER, task_of(8, CLOCK), 4);
    gpu_reset(&mut manager);
    // The notes app's task ends right after the reset: its window is kept for it.
    task_event(&mut manager, TaskEvent::Removed { task_id: 7 });
    assert!(logged(
        &manager,
        "task window 7's task ended right after a GPU reset"
    ));
    // The stall and the kept window's wait fall due in the same look. The stall is looked at
    // first, so the app whose window was kept is opened again too.
    later(&mut manager, 31);
    manager.tick();
    assert_eq!(
        manager.platform().recovered,
        vec![(true, vec![CLOCK.to_string(), PACKAGE.to_string()])]
    );
    assert!(logged(
        &manager,
        "1 task window(s) kept through a GPU reset close: their app did not come back"
    ));
}

#[test]
fn nfr3_a_look_takes_its_steps_in_order() {
    let mut manager = with_window();
    // An app whose window program never connects.
    task_event(&mut manager, TaskEvent::App(app_of(CLOCK)));
    task_event(&mut manager, TaskEvent::Updated(task_of(8, CLOCK)));
    gpu_reset(&mut manager);
    task_event(&mut manager, TaskEvent::Removed { task_id: 7 });
    step(&mut manager, ManagerEvent::CoversChanged);
    later(&mut manager, 31);
    manager.platform_mut().calls.clear();
    manager.tick();
    assert!(in_order(
        &manager.platform().calls,
        &[
            "recover_device",
            "gpu_generation",
            "renderer_generation",
            "frames_shown",
            "blank_frames",
            "watch_blank_frames",
            "log: 1 task window(s) kept through a GPU reset close",
            "log: com.example.clock's window program did not start in time; 1 window(s) stay \
             closed",
            "covered_windows",
        ]
    ));
}

#[test]
fn nfr3_a_manager_with_nothing_to_wait_for_sleeps_until_an_event() {
    let mut manager = Manager::new(Fake::new());
    manager.after_wake();
    assert_eq!(manager.next_wake(), None);
    let start = manager.platform().clock.expect("set");
    step(&mut manager, ManagerEvent::Look);
    // An event brings one look, no sooner than the pace allows.
    let next = manager.next_wake().expect("a look is due");
    assert!(next > start);
}

#[test]
fn fr3_finishing_lets_every_window_host_go() {
    let mut manager = with_window();
    manager.platform_mut().calls.clear();
    manager.finish();
    assert_eq!(manager.platform().disconnected, vec![HOST]);
    assert!(manager.platform().connections_closed);
    assert_eq!(manager.platform().unrouted, 1);
    assert!(!manager.platform().hearing);
    assert!(in_order(
        &manager.platform().calls,
        &[
            "stop_cover_events",
            "disconnect 1",
            "close_connections",
            "unroute"
        ]
    ));
}
