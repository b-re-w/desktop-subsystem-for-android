//! The window manager's rules where the task windows are its own (a Wayland desktop), through
//! a fake desktop and a fake subsystem side.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use super::*;
use crate::compositor::caption::CaptionBand;
use crate::compositor::frame_stall::Stall;
use crate::compositor::task_windows::WindowChange;
use crate::compositor::window_hosts::FromHost;
use crate::compositor::window_manager::{Focus, ManagerEvent};
use crate::compositor::window_monitor::DesktopMonitor;
use crate::tasks::{AppInfo, Bounds, PinShortcutRequest, Task, TaskEvent, TaskRequest};

const PACKAGE: &str = "com.example.notes";

/// The DPI of the desktop's one monitor, twice the base.
const DPI: u32 = 192;

/// A desktop that records each change its windows are given.
#[derive(Default)]
struct Desk {
    changes: Vec<WindowChange>,
    open: BTreeSet<i32>,
    apps: Vec<String>,
}

impl OwnWindows<AppInfo> for Desk {
    fn change(&mut self, change: &WindowChange) {
        match change {
            WindowChange::Open { task_id, .. } => {
                self.open.insert(*task_id);
            }
            WindowChange::Close { task_id } => {
                self.open.remove(task_id);
            }
            _ => {}
        }
        self.changes.push(change.clone());
    }

    fn dpi(&self, window: i32) -> Option<u32> {
        self.open.contains(&window).then_some(DPI)
    }

    fn has_window(&self, window: i32) -> bool {
        self.open.contains(&window)
    }

    fn set_app(&mut self, app: &AppInfo) {
        self.apps.push(app.package_name.clone());
    }

    fn monitors(&self) -> Vec<DesktopMonitor> {
        vec![DesktopMonitor {
            id: "1".into(),
            dpi: DPI,
            main: false,
            work: (0, 0, 2560, 1440),
        }]
    }

    fn caption_band_at(&self, dpi: u32) -> CaptionBand {
        CaptionBand {
            height: dpi / 2,
            start_width: dpi,
            end_width: dpi,
            app_drawn_height: 0,
        }
    }

    fn knows_opening_monitor(&self) -> bool {
        false
    }
}

/// What the subsystem side heard.
#[derive(Default)]
struct Heard {
    requests: Vec<TaskRequest>,
    focus: Vec<Focus>,
    apps: Vec<String>,
    lines: Vec<String>,
}

struct Side(Rc<RefCell<Heard>>);

impl OwnWindowsSide<AppInfo, PinShortcutRequest> for Side {
    fn request(&mut self, request: TaskRequest) -> bool {
        self.0.borrow_mut().requests.push(request);
        true
    }

    fn installed(&mut self, _apps: &[AppInfo]) {}

    fn app_changed(&mut self, app: &AppInfo) -> bool {
        let mut heard = self.0.borrow_mut();
        let new = !heard.apps.contains(&app.package_name);
        heard.apps.push(app.package_name.clone());
        new
    }

    fn pin_requested(&mut self, _request: &PinShortcutRequest) -> Result<(), TaskRequest> {
        Ok(())
    }

    fn open_app_page(&mut self, _package: &str) -> Result<(), String> {
        Ok(())
    }

    fn renderer_generation(&mut self) -> u64 {
        0
    }

    fn recover(&mut self, _stall: &Stall, _packages: Vec<String>) {}

    fn focus(&mut self, focus: &Focus) {
        self.0.borrow_mut().focus.push(*focus);
    }

    fn log(&mut self, line: &str) {
        self.0.borrow_mut().lines.push(line.to_string());
    }
}

type Wm = OwnManager<Desk, AppInfo, PinShortcutRequest>;

fn manager() -> (Wm, Rc<RefCell<Heard>>) {
    let heard = Rc::new(RefCell::new(Heard::default()));
    let platform = OwnWindowsPlatform::new(Desk::default(), Box::new(Side(heard.clone())));
    (Wm::new(platform), heard)
}

fn app() -> AppInfo {
    AppInfo {
        package_name: PACKAGE.into(),
        label: "Notes".into(),
        ..AppInfo::default()
    }
}

fn task(task_id: i32) -> Task {
    Task {
        task_id,
        package_name: PACKAGE.into(),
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

/// One event, and the loop's wake after it, as the compositor's loop does.
fn step(manager: &mut Wm, event: ManagerEvent<(), AppInfo, PinShortcutRequest>) {
    manager.handle(event);
    manager.after_wake();
}

fn task_event(manager: &mut Wm, event: TaskEvent) {
    step(manager, ManagerEvent::Task(Box::new(event)));
}

/// Opens `task` with its frames on display 3.
fn open_task(manager: &mut Wm, task: Task) {
    let task_id = task.task_id;
    task_event(manager, TaskEvent::App(app()));
    task_event(manager, TaskEvent::Updated(task));
    task_event(
        manager,
        TaskEvent::Frames {
            task_id,
            display_id: 3,
        },
    );
}

fn with_window() -> (Wm, Rc<RefCell<Heard>>) {
    let (mut manager, heard) = manager();
    open_task(&mut manager, task(7));
    (manager, heard)
}

/// A window's report, as the desktop's event hands it on, and the loop's wake after it.
fn told(manager: &mut Wm, from: FromHost) {
    report(manager, from);
    manager.after_wake();
}

fn changes(manager: &Wm) -> &[WindowChange] {
    &manager.platform().windows().changes
}

fn resizes_of(changes: &[WindowChange], window: i32) -> usize {
    changes
        .iter()
        .filter(
            |change| matches!(change, WindowChange::Resize { task_id, .. } if *task_id == window),
        )
        .count()
}

fn last_resize_asked(heard: &Heard, window: i32) -> Option<(u32, u32)> {
    heard
        .requests
        .iter()
        .rev()
        .find_map(|request| match request {
            TaskRequest::Resize {
                task_id,
                width,
                height,
                ..
            } if *task_id == window => Some((*width, *height)),
            _ => None,
        })
}

#[test]
fn fr4_a_window_opens_at_once_and_takes_its_size_on_its_monitor() {
    let (mut manager, _heard) = manager();
    task_event(&mut manager, TaskEvent::App(app()));
    task_event(&mut manager, TaskEvent::Updated(task(7)));
    // No window program is started and waited for: the window is open after the one event.
    assert!(manager.platform().windows().has_window(7));
    let changes = changes(&manager);
    let opened = changes
        .iter()
        .position(|change| matches!(change, WindowChange::Open { task_id: 7, .. }))
        .expect("the window opened");
    assert_eq!(
        resizes_of(&changes[opened..], 7),
        1,
        "the window takes its size on the monitor it opened on, once"
    );
}

#[test]
fn fr4_a_later_monitor_scale_is_a_move_that_resizes_nothing_at_once() {
    let (mut manager, _heard) = with_window();
    let before = changes(&manager).len();
    // The desktop says the window is on a monitor of another scale: a move, whose density
    // and size change once the move ends, not a second opening.
    report(
        &mut manager,
        FromHost::Dpi {
            task_id: 7,
            dpi: 96,
        },
    );
    assert_eq!(resizes_of(&changes(&manager)[before..], 7), 0);
}

#[test]
fn fr4_a_window_the_desktop_resized_resizes_its_task() {
    let (mut manager, heard) = with_window();
    told(
        &mut manager,
        FromHost::Resized {
            task_id: 7,
            width: 800,
            height: 500,
        },
    );
    assert_eq!(last_resize_asked(&heard.borrow(), 7), Some((800, 500)));
}

#[test]
fn fr4_the_size_an_edge_drag_released_stays() {
    let (mut manager, heard) = with_window();
    told(
        &mut manager,
        FromHost::Dragging {
            task_id: 7,
            dragging: true,
        },
    );
    told(
        &mut manager,
        FromHost::Resized {
            task_id: 7,
            width: 800,
            height: 500,
        },
    );
    let during = heard.borrow().requests.len();
    told(
        &mut manager,
        FromHost::Dragging {
            task_id: 7,
            dragging: false,
        },
    );
    let heard = heard.borrow();
    assert!(heard.requests.len() > during, "the release asks once more");
    assert_eq!(last_resize_asked(&heard, 7), Some((800, 500)));
}

#[test]
fn fr4_a_maximized_window_keeps_the_size_the_desktop_gave_it() {
    let (mut manager, heard) = with_window();
    told(
        &mut manager,
        FromHost::Held {
            task_id: 7,
            held: true,
        },
    );
    told(
        &mut manager,
        FromHost::Resized {
            task_id: 7,
            width: 2560,
            height: 1400,
        },
    );
    assert!(heard
        .borrow()
        .lines
        .iter()
        .any(|line| line.contains("task 7: its window keeps the size the desktop gave it")));
    assert!(last_resize_asked(&heard.borrow(), 7).is_some());
}

#[test]
fn fr4_the_largest_size_the_guest_gives_reaches_the_window() {
    let (mut manager, _heard) = manager();
    let limited = Task {
        max_width: 1280,
        max_height: 800,
        ..task(7)
    };
    open_task(&mut manager, limited);
    let limit = changes(&manager).iter().any(|change| {
        matches!(
            change,
            WindowChange::TaskSize {
                task_id: 7,
                max: Some(_),
                ..
            }
        )
    });
    assert!(limit, "the window keeps to the size limit");
}

#[test]
fn fr4_frames_of_a_display_go_to_the_window_of_its_task() {
    let (mut manager, _heard) = with_window();
    assert_eq!(frame_target(&mut manager, 3), Some((7, 7)));
    assert_eq!(frame_target(&mut manager, 4), None);
    assert_eq!(manager.task_of(7), Some(7));
}

#[test]
fn fr4_a_window_the_user_closes_closes_and_comes_back_when_android_keeps_its_task() {
    let (mut manager, heard) = with_window();
    told(&mut manager, FromHost::Closed { task_id: 7 });
    assert!(heard
        .borrow()
        .requests
        .contains(&TaskRequest::Close { task_id: 7 }));
    assert!(!manager.platform().windows().has_window(7));
    step(&mut manager, ManagerEvent::CloseFailed(7));
    assert!(manager.platform().windows().has_window(7));
}

#[test]
fn fr4_a_report_of_a_window_no_app_shows_is_dropped() {
    let (mut manager, heard) = with_window();
    let asked = heard.borrow().requests.len();
    told(
        &mut manager,
        FromHost::Resized {
            task_id: 9,
            width: 800,
            height: 500,
        },
    );
    assert_eq!(heard.borrow().requests.len(), asked);
}

#[test]
fn fr4_what_the_guest_says_of_an_app_reaches_its_windows() {
    let (mut manager, heard) = manager();
    task_event(&mut manager, TaskEvent::App(app()));
    assert!(manager
        .platform()
        .windows()
        .apps
        .contains(&PACKAGE.to_string()));
    assert!(heard.borrow().apps.contains(&PACKAGE.to_string()));
}

#[test]
fn fr30_controllers_stop_reaching_android_when_its_focused_window_closes() {
    let (mut manager, heard) = with_window();
    told(
        &mut manager,
        FromHost::Focus {
            task_id: 7,
            focused: true,
        },
    );
    assert_eq!(
        heard.borrow().focus.last().map(|focus| focus.windows),
        Some(1)
    );
    task_event(&mut manager, TaskEvent::Removed { task_id: 7 });
    assert_eq!(
        heard.borrow().focus.last().map(|focus| focus.windows),
        Some(0)
    );
}
