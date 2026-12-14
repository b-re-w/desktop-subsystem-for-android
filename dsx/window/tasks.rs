//! A guest's app tasks as their windows know them: where each task is, what its window shows,
//! and what the host asks of the guest about its tasks.
//!
//! The guest reports each app task the host shows as a window ([`Task`]); the window code
//! answers with [`TaskRequest`]s, and [`coalesce`] folds a run of them waiting to be sent into
//! the ones still worth sending. Every change to the tasks reaches the window code as a
//! [`TaskEvent`]. What a subsystem keeps about the apps themselves stays with the subsystem; the
//! window code reads an app through [`AppLook`].

/// A rectangle in guest display pixels: left and top inclusive, right and bottom exclusive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Bounds {
    /// The width in pixels; zero for a rectangle whose right edge is not past its left.
    pub fn width(&self) -> u32 {
        (i64::from(self.right) - i64::from(self.left)).clamp(0, i64::from(u32::MAX)) as u32
    }

    /// The height in pixels; zero for a rectangle whose bottom edge is not below its top.
    pub fn height(&self) -> u32 {
        (i64::from(self.bottom) - i64::from(self.top)).clamp(0, i64::from(u32::MAX)) as u32
    }
}

/// One app task, as the agent last described it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Task {
    /// The guest's task ID, unique while the task lives.
    pub task_id: i32,
    /// Where the task's window is on the guest's freeform display.
    pub bounds: Bounds,
    /// The package of the task's root activity.
    pub package_name: String,
    /// The title the task's window shows.
    pub label: String,
    /// Whether the task has input focus in the guest.
    pub focused: bool,
    /// The density the task's app draws at, in dots per inch (130 at a scale of 100%); 0
    /// when the agent could not read it.
    pub density_dpi: u32,
    /// The largest size the guest can give the task, in its display pixels; 0 when unknown.
    pub max_width: u32,
    pub max_height: u32,
    /// The smallest size the guest gives the task, in its display pixels; 0 when unknown.
    pub min_width: u32,
    pub min_height: u32,
    /// Whether the task's app asked for a light status bar (dark icons) or a dark one.
    pub status_bar: StatusBarAppearance,
    /// The status bar color the app set, as 0xAARRGGBB; 0 when none.
    pub status_bar_color: u32,
    /// The orientation the task's top activity is locked to, if any.
    pub orientation: TaskOrientation,
    /// Which kind of full screen the task's app asks for, if any.
    pub fullscreen_request: FullScreenRequest,
    /// Whether the task's app went into picture-in-picture.
    pub picture_in_picture: bool,
    /// Whether the task's app draws its own title bar: it asked for a transparent caption bar
    /// background, so the window draws only its caption buttons and the app's icon over it.
    pub transparent_caption: bool,
    /// While [`Task::transparent_caption`] is set: where in the title bar band the app has
    /// controls, relative to the task's top left corner. The rest of the band drags the
    /// window.
    pub caption_interactive: Vec<Bounds>,
    /// Whether the task is past its first screen, so it has somewhere to go back to.
    pub can_go_back: bool,
    /// Whether the task's top activity says it handles a change of density itself, so
    /// the guest redraws it at a new density instead of relaunching it.
    pub handles_density_change: bool,
    /// Whether the guest can give the task a new density without relaunching its activity
    /// although the activity does not say it handles one: the guest's framework can mark the
    /// task for it. Only then does an app the user set to forced system scaling follow its
    /// monitor's density.
    pub forced_density_available: bool,
    /// Set when this is not an app task but an app overlay window, which the guest reports the
    /// same way ([`OverlayWindow`]).
    pub overlay: Option<OverlayWindow>,
    /// Whether the task's app starts below the title bar, as the user chose for the app when
    /// the task started: the guest gives it no top inset to handle, and the window paints
    /// its band itself.
    pub below_title_bar: bool,
    /// Whether the task's app has the title bar contract forced on it, as the guest settled it
    /// when the task started: the app draws in the band although it never asked, and cannot
    /// know where an icon cell would be, so the window draws none.
    pub title_bar_contract_forced: bool,
}

/// An app overlay window: a window an app adds over other apps with the guest's permission to
/// display over other apps, such as floating lyrics, a chat head or a screen filter. The guest
/// reports it as a [`Task`] with [`Task::overlay`] set: `task_id` is the overlay's ID (never a
/// task's: overlays are numbered from [`OVERLAY_ID_BASE`]), `bounds` the frame of its surface
/// on the guest's display, `density_dpi` the display's density and `max_width` by
/// `max_height` the display's size. The host shows it in a borderless window of its own that
/// stays above the others, and never closes, resizes or reconfigures it: all of that is its
/// app's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct OverlayWindow {
    /// The window's type as the guest numbers it: 2038 for an app's overlay.
    pub window_type: i32,
    /// Whether the window may take the keyboard focus.
    pub focusable: bool,
    /// Whether the window takes pointer input.
    pub touchable: bool,
    /// The density the app draws the window at once it took the one the window manager asked
    /// for it ([`TaskRequest::SetOverlayDensity`]), in dots per inch; 0 while the app draws it
    /// as the rest of its process.
    pub density_dpi: u32,
    /// For a dialog of the system about one app's task (an app not responding, an app that
    /// keeps stopping): that task. Its window owns the overlay's window, which is modal to it.
    /// 0 for an app's overlay and a system dialog about no task, which opens on its own.
    pub owner_task_id: i32,
}

/// The first ID the guest gives an app overlay window. The guest's task IDs stay far below it.
pub const OVERLAY_ID_BASE: i32 = 0x4000_0000;

/// The orientation a task's top activity asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TaskOrientation {
    /// Not locked, or unknown.
    #[default]
    Unspecified,
    Portrait,
    Landscape,
}

/// How a task's app asks to fill the screen. The user's settings say where each kind is
/// shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FullScreenRequest {
    /// It does not.
    #[default]
    None,
    /// A clear request: the task left the freeform windowing mode for fullscreen, its theme
    /// asks for a full screen window, or it hides both system bars while it asks for a
    /// landscape orientation, as a video player's full screen button does.
    Explicit,
    /// It hides both system bars and asks for no landscape orientation (immersive mode, as a
    /// feed of short videos does).
    BarsHidden,
}

/// What an app told the system about its status bar's icons.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum StatusBarAppearance {
    /// The app did not say, or the agent could not read it.
    #[default]
    Unspecified,
    /// Dark icons on a light status bar.
    Light,
    /// Light icons on a dark status bar.
    Dark,
}

impl Task {
    /// The largest size the guest can give the task, when the agent said.
    pub fn max_size(&self) -> Option<(u32, u32)> {
        (self.max_width > 0 && self.max_height > 0).then_some((self.max_width, self.max_height))
    }

    /// The smallest size the guest gives the task, when the agent said.
    pub fn min_size(&self) -> Option<(u32, u32)> {
        (self.min_width > 0 || self.min_height > 0).then_some((self.min_width, self.min_height))
    }

    /// Whether the task's app asks to fill the screen, in either way.
    pub fn asks_for_full_screen(&self) -> bool {
        self.fullscreen_request != FullScreenRequest::None
    }

    /// Whether this is an app overlay window rather than an app task.
    pub fn is_overlay(&self) -> bool {
        self.overlay.is_some()
    }

    /// Whether this is an overlay that covers the guest's whole display, as a screen filter or
    /// a dimmer does. Such an overlay gets no window: on the user's desktop it would cover
    /// everything, and take every click if it takes input. The guest draws it over every app's
    /// window instead, as it covers every app on a phone's screen. An overlay whose display
    /// the guest did not size is not taken for one.
    pub fn covers_display(&self) -> bool {
        self.is_overlay()
            && self.max_width > 0
            && self.max_height > 0
            && self.bounds.left <= 0
            && self.bounds.top <= 0
            && i64::from(self.bounds.right) >= i64::from(self.max_width)
            && i64::from(self.bounds.bottom) >= i64::from(self.max_height)
    }
}

/// One of the guest's settings pages for an app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AppSettingsPage {
    /// The app's info: its permissions, storage and notifications.
    #[default]
    Details,
    /// The app's aspect ratio, which the user may override.
    AspectRatio,
    /// Whether the links the app supports open in the app or in the browser.
    OpenByDefault,
    /// The app's notifications: which it may post, and how each kind sounds and shows.
    Notifications,
}

/// The title bar band a task window shows at one density, in that density's pixels: its
/// height, how far the icon's cell reaches in from its left end and the caption buttons from
/// its right end, and its height while the task's app draws its own title bar
/// ([`TaskRequest::CaptionGeometry`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DensityCaption {
    pub density_dpi: u32,
    pub height: u32,
    pub start_width: u32,
    pub end_width: u32,
    pub app_drawn_height: u32,
}

/// What the host asks of the guest about its tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskRequest {
    /// The apps whose tasks start below the title bar, as the user chose for each: the guest
    /// gives a task of one of them no status bar inset and a caption inset the framework
    /// consumes for the app. The list replaces the one before, and counts when a task starts.
    /// With it, the apps that keep their focus while another app's window has it
    /// (`keep_focus`, "keep game focus"): while a task of one of them stays visible, the guest
    /// does not tell its app that it lost the focus. That list replaces the one before too,
    /// and counts at once. And the apps that draw in the title bar (`title_bar_contract`):
    /// a task of one of them is treated as if its app had asked for a transparent caption bar
    /// background, gets no top inset, and has its windows find their controls in the band
    /// themselves. That list counts when a task starts, as the first does. And the
    /// apps that draw in the title bar by the guest's desktop caption contract themselves
    /// (`desktop_caption`): a task of one of them gets the caption bar inset of the guest's own
    /// desktop windows, with the host's icon cell and caption buttons as its bounding
    /// rectangles and no status bar inset, so the app finds room in the title bar and asks for
    /// the transparent caption itself. That list counts when a task starts too.
    CaptionCompat {
        below_title_bar: Vec<String>,
        keep_focus: Vec<String>,
        title_bar_contract: Vec<String>,
        desktop_caption: Vec<String>,
    },
    /// The title bar band the task windows draw at each density a task can draw at on the
    /// host's monitors, in that density's pixels, so the guest gives a task its band before
    /// its window opens and says it. The list replaces the one before.
    CaptionGeometry { bands: Vec<DensityCaption> },
    /// The user closed the task's window; the agent ends the task.
    Close { task_id: i32 },
    /// Start the app's launcher activity as a new task in its own window.
    Launch { package_name: String },
    /// Start another task of an app that supports several windows, even when it has one, in
    /// a window of its own: the system menu's New window.
    NewWindow { package_name: String },
    /// Open one of the guest's settings pages of the app (`page`) in a window of its own, as
    /// the system menu's Aspect ratio and Open by default do.
    OpenAppSettings {
        package_name: String,
        page: AppSettingsPage,
    },
    /// The user resized the task's window: the task takes its client size, in guest
    /// display pixels. `live` is true while the user is still dragging the window's edge:
    /// the task takes the size without being reconfigured, so its activities lay out again
    /// instead of being recreated at every step. The first request with `live` false, sent
    /// when the drag ends, reconfigures the task once for its final size.
    Resize {
        task_id: i32,
        width: u32,
        height: u32,
        live: bool,
    },
    /// The task's window is on a monitor of another scale: the task draws at this density.
    /// `forced` when the task's app is set to System (forced) scaling: the guest gives the task
    /// the density without relaunching its activity, or gives it none.
    SetDensity {
        task_id: i32,
        density_dpi: u32,
        forced: bool,
    },
    /// The window of an app overlay window is on a monitor whose density differs from the one
    /// its app (set to System (forced) scaling) draws at: the app draws that window alone at
    /// this density, or at its own again with 0.
    SetOverlayDensity { overlay_id: i32, density_dpi: u32 },
    /// The task's window draws its title bar over the top `height` pixels of the task: the
    /// task gets a top system bar inset of that height. 0 removes it. `start_width` and
    /// `end_width` are how far the window's icon and its caption buttons reach into the band
    /// from its left and right ends, which an app drawing its own title bar keeps clear.
    /// `app_drawn_height` is the band's height while the task's app draws its own title bar,
    /// which the guest gives such a task instead of `height`.
    SetCaption {
        task_id: i32,
        height: u32,
        start_width: u32,
        end_width: u32,
        app_drawn_height: u32,
    },
    /// Where the task's window shows a clear full screen request of its app: with
    /// `in_window`, a task that leaves freeform for fullscreen is put back in freeform at the
    /// bounds it had, so its window keeps its size; without it, the task fills the screen.
    SetFullScreen { task_id: i32, in_window: bool },
    /// The size the task returns to when the activity on top of it now finishes, in the
    /// guest's pixels, so that the activity below comes back at the size it had and is not
    /// relaunched; 0 by 0 takes it away. Only a task's latest one counts.
    SetReturnSize {
        task_id: i32,
        width: u32,
        height: u32,
    },
    /// The size the task takes when an activity that declares a fixed orientation its size does
    /// not have starts on top of it, in the guest's pixels: its window's client area turned on
    /// its side. The guest gives it to the task before the activity is first laid out, so the
    /// activity is not relaunched when the window turns; 0 by 0 while the window may not turn.
    /// Only a task's latest one counts.
    SetTurnSize {
        task_id: i32,
        width: u32,
        height: u32,
    },
    /// Whether any task window is shown: open and not minimized. Once none has been shown for
    /// a while the guest's screen goes off and the guest goes into Doze; it wakes as soon as
    /// a window is shown again.
    WindowsShown { shown: bool },
    /// The tasks whose window is shown: open and not minimized. The guest keeps less memory
    /// for a minimized task's app.
    TasksShown { task_ids: Vec<i32> },
    /// End every process of the app and give its memory back to the host, even one kept
    /// running by a widget or a foreground service: the user's Stop.
    StopApp { package_name: String },
    /// Start one of the app's shortcuts as a task in its own window: its jump list task or
    /// desktop shortcut.
    LaunchShortcut {
        package_name: String,
        shortcut_id: String,
    },
    /// The user's answer to an app's request to put a shortcut on the desktop.
    AnswerPinShortcut { request_id: u32, accepted: bool },
    /// The task's window has no frame yet, as a window reopened after the agent restarted:
    /// the guest presents once and sends the task's current frame even when nothing in it
    /// changed, so a still app's window shows it at once.
    RequestFrame { task_id: i32 },
    /// The window manager's answer to a press of a key command (its keys going down in the
    /// task's window): how the window took the keys, or that no window shows the task. It goes
    /// to the service, which passes it to the press that waits for it; the guest never sees it.
    AnswerKeys {
        press_id: u64,
        outcome: crate::keys::KeysOutcome,
    },
}

impl TaskRequest {
    /// What the request asks for, in words for a log line. `guest` is the guest's name, for a
    /// request that names it.
    pub fn describe(&self, guest: &str) -> String {
        match self {
            TaskRequest::Close { task_id } => format!("end task {task_id}"),
            TaskRequest::CaptionGeometry { bands } => format!(
                "the title bar is {}",
                bands
                    .iter()
                    .map(|band| format!(
                        "{} pixels high ({} where the app draws it) at {} dpi, its icon {} and \
                         its buttons {} in",
                        band.height,
                        band.app_drawn_height,
                        band.density_dpi,
                        band.start_width,
                        band.end_width
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            TaskRequest::CaptionCompat {
                below_title_bar,
                keep_focus,
                title_bar_contract,
                desktop_caption,
            } => format!(
                "start the tasks of {} apps below the title bar, let {} apps draw in the title \
                 bar, give {} apps the desktop caption insets, and keep the focus of {} apps",
                below_title_bar.len(),
                title_bar_contract.len(),
                desktop_caption.len(),
                keep_focus.len()
            ),
            TaskRequest::Launch { package_name } => format!("launch {package_name}"),
            TaskRequest::NewWindow { package_name } => {
                format!("open a new window of {package_name}")
            }
            TaskRequest::OpenAppSettings { package_name, page } => {
                let page = match page {
                    AppSettingsPage::Details => "info",
                    AppSettingsPage::AspectRatio => "aspect ratio",
                    AppSettingsPage::OpenByDefault => "open by default",
                    AppSettingsPage::Notifications => "notifications",
                };
                format!("open {guest}'s {page} page of {package_name}")
            }
            TaskRequest::Resize {
                task_id,
                width,
                height,
                live: false,
            } => format!("resize task {task_id} to {width}x{height}"),
            TaskRequest::Resize {
                task_id,
                width,
                height,
                live: true,
            } => format!("resize task {task_id} to {width}x{height} while it is dragged"),
            TaskRequest::SetDensity {
                task_id,
                density_dpi,
                forced: false,
            } => format!("draw task {task_id} at {density_dpi} dpi"),
            TaskRequest::SetDensity {
                task_id,
                density_dpi,
                forced: true,
            } => format!("draw task {task_id} at {density_dpi} dpi without a relaunch"),
            TaskRequest::SetOverlayDensity {
                overlay_id,
                density_dpi: 0,
            } => format!("draw overlay {overlay_id} at its app's density again"),
            TaskRequest::SetOverlayDensity {
                overlay_id,
                density_dpi,
            } => format!("draw overlay {overlay_id} at {density_dpi} dpi"),
            TaskRequest::SetCaption {
                task_id,
                height,
                app_drawn_height,
                ..
            } => format!(
                "give task {task_id} a title bar inset of {height} pixels, {app_drawn_height} \
                 where its app draws the title bar"
            ),
            TaskRequest::SetFullScreen {
                task_id,
                in_window: true,
            } => format!("keep task {task_id} inside its window when it asks for full screen"),
            TaskRequest::SetFullScreen {
                task_id,
                in_window: false,
            } => format!("let task {task_id} fill the screen when it asks for full screen"),
            TaskRequest::SetReturnSize {
                task_id,
                width: 0,
                height: 0,
            } => format!("give task {task_id} no size to return to"),
            TaskRequest::SetReturnSize {
                task_id,
                width,
                height,
            } => format!(
                "return task {task_id} to {width}x{height} when the activity on top of it finishes"
            ),
            TaskRequest::SetTurnSize {
                task_id,
                width: 0,
                height: 0,
            } => format!("give task {task_id} no size to turn to"),
            TaskRequest::SetTurnSize {
                task_id,
                width,
                height,
            } => format!(
                "turn task {task_id} to {width}x{height} when an activity of the other \
                 orientation starts on it"
            ),
            TaskRequest::WindowsShown { shown: true } => "wake for a shown window".into(),
            TaskRequest::WindowsShown { shown: false } => {
                "let the screen go off with no window shown".into()
            }
            TaskRequest::TasksShown { task_ids } => {
                format!("keep memory for the shown tasks {task_ids:?}")
            }
            TaskRequest::StopApp { package_name } => {
                format!("stop {package_name} and give its memory back")
            }
            TaskRequest::LaunchShortcut {
                package_name,
                shortcut_id,
            } => format!("start the shortcut {shortcut_id:?} of {package_name}"),
            TaskRequest::AnswerPinShortcut {
                request_id,
                accepted: true,
            } => format!("pin the shortcut of request {request_id}"),
            TaskRequest::AnswerPinShortcut {
                request_id,
                accepted: false,
            } => format!("decline the shortcut of request {request_id}"),
            TaskRequest::RequestFrame { task_id } => {
                format!("send the current frame of task {task_id}")
            }
            TaskRequest::AnswerKeys { press_id, outcome } => {
                format!("answer key press {press_id}: {outcome:?}")
            }
        }
    }
}

/// Folds a run of requests waiting to be sent into the ones still worth sending.
///
/// Only a task's latest size and latest density count: while the user drags a window's
/// edge, the sizes it passed through are dropped rather than queued, so the guest never
/// works through a backlog. The latest size goes as it was asked for, live or not, so the
/// request that ends a drag (not live) is never dropped for a live one before it, and a run
/// of steps still being dragged stays live. The latest of each keeps its place, so a density followed by
/// the size that goes with it still arrives in that order. Closes and launches are kept, in
/// order.
pub fn coalesce(requests: Vec<TaskRequest>) -> Vec<TaskRequest> {
    let superseded = |index: usize, request: &TaskRequest| {
        requests[index + 1..]
            .iter()
            .any(|later| match (request, later) {
                // The size that ends a drag (not live) is the user's final choice: a live size
                // queued after it never replaces it.
                (
                    TaskRequest::Resize {
                        task_id: a,
                        live: first_live,
                        ..
                    },
                    TaskRequest::Resize {
                        task_id: b,
                        live: later_live,
                        ..
                    },
                ) => a == b && (*first_live || !*later_live),
                (
                    TaskRequest::SetDensity { task_id: a, .. },
                    TaskRequest::SetDensity { task_id: b, .. },
                ) => a == b,
                (
                    TaskRequest::SetOverlayDensity { overlay_id: a, .. },
                    TaskRequest::SetOverlayDensity { overlay_id: b, .. },
                ) => a == b,
                (
                    TaskRequest::SetCaption { task_id: a, .. },
                    TaskRequest::SetCaption { task_id: b, .. },
                ) => a == b,
                (
                    TaskRequest::SetFullScreen { task_id: a, .. },
                    TaskRequest::SetFullScreen { task_id: b, .. },
                ) => a == b,
                (
                    TaskRequest::SetReturnSize { task_id: a, .. },
                    TaskRequest::SetReturnSize { task_id: b, .. },
                ) => a == b,
                (
                    TaskRequest::SetTurnSize { task_id: a, .. },
                    TaskRequest::SetTurnSize { task_id: b, .. },
                ) => a == b,
                (TaskRequest::WindowsShown { .. }, TaskRequest::WindowsShown { .. }) => true,
                (TaskRequest::TasksShown { .. }, TaskRequest::TasksShown { .. }) => true,
                (TaskRequest::CaptionCompat { .. }, TaskRequest::CaptionCompat { .. }) => true,
                (TaskRequest::CaptionGeometry { .. }, TaskRequest::CaptionGeometry { .. }) => true,
                (
                    TaskRequest::RequestFrame { task_id: a },
                    TaskRequest::RequestFrame { task_id: b },
                ) => a == b,
                _ => false,
            })
    };
    // A live size queued after the size that ended a drag is a late echo of the drag: it is
    // dropped, so the drag's end goes out last.
    let after_drag_end = |index: usize, request: &TaskRequest| {
        match request {
        TaskRequest::Resize {
            task_id: a,
            live: true,
            ..
        } => requests[..index].iter().any(|earlier| {
            matches!(earlier, TaskRequest::Resize { task_id: b, live: false, .. } if b == a)
        }),
        _ => false,
    }
    };
    requests
        .iter()
        .enumerate()
        .filter(|(index, request)| !superseded(*index, request))
        .filter(|(index, request)| !after_drag_end(*index, request))
        .map(|(_, request)| request.clone())
        .collect()
}

/// Whether `id` can name a shortcut on a command line and in a file: not empty, at most 256
/// characters, and no control characters. The guest may take any string as an ID; one that is not
/// this is left out of the jump list rather than passed to a shell.
pub fn is_valid_shortcut_id(id: &str) -> bool {
    !id.is_empty() && id.chars().count() <= 256 && !id.chars().any(char::is_control)
}

/// What a task's window shows of an app the guest has a task of, whatever else the subsystem
/// knows about it.
pub trait AppLook {
    /// The app's package, which names its tasks.
    fn package_name(&self) -> &str;
    /// The name the app goes by.
    fn display_name(&self) -> &str;
    /// The app's launcher icon as a PNG image; empty when the guest gave none.
    fn icon_png(&self) -> &[u8];
    /// The icon a window's title bar shows, as a PNG image; empty when it shows the launcher
    /// icon there.
    fn caption_icon_png(&self) -> &[u8];
    /// Whether the app supports several windows at once, so its windows offer New window.
    fn multiple_windows(&self) -> bool;
}

/// A change to the guest's tasks.
///
/// `A` is what the subsystem knows of one of the guest's apps, and `P` an app's request to put
/// one of its shortcuts on the desktop: both are the subsystem's own, and the window code reads
/// an app only through [`AppLook`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEvent<A, P> {
    /// A task appeared, or something its window shows changed. It carries the whole task.
    Updated(Task),
    /// The task ended.
    Removed { task_id: i32 },
    /// The task's frames now arrive on the graphics stream as posts to `display_id`.
    Frames { task_id: i32, display_id: u32 },
    /// The name or icon of an app changed, or the app is about to have its first task.
    App(A),
    /// The cursor of the editor focused in the task moved, or an editor gained the focus.
    /// It only places the input method's windows, so it is passed on as it comes and is not
    /// part of the tasks a late watcher starts from.
    ImeCursor {
        task_id: i32,
        cursor: crate::ime::ImeCursor,
    },
    /// The editor focused in the task changed: its kind, its text or its selection. The
    /// window's input method reads the editor from it, so like the cursor it is passed on as
    /// it comes and is not part of the tasks a late watcher starts from.
    ImeEditor {
        task_id: i32,
        editor: crate::ime::ImeEditor,
    },
    /// The apps installed in the guest that a launcher lists changed. It carries the whole
    /// list, in package order, as the host's start menu shows it.
    Installed(Vec<A>),
    /// An app asks for one of its shortcuts on the desktop. Like the cursor it is passed on as
    /// it comes and is not part of the tasks a late watcher starts from.
    PinShortcut(P),
    /// A view of the task's app holds pointer capture now (`captured`), or no longer does. The
    /// task's window holds the pointer for it while it is the active window. A task holding it
    /// is part of the tasks a late watcher starts from, so a window manager that starts again
    /// knows it.
    PointerCapture { task_id: i32, captured: bool },
    /// Keys the subsystem's command line presses in the task's window, or releases: the window
    /// runs them through its app's key map as the keyboard's keys. Passed on as it comes, and
    /// not part of the tasks a late watcher starts from.
    WindowKeys(crate::keys::WindowKeys),
    /// The app was asked to open (from the command line, an installer, a shortcut). The guest
    /// brings a task the app has forward rather than starting one, which no other event says,
    /// so the window manager hears this to open a window of the app's that never showed. Like
    /// the cursor it is passed on as it comes and is not part of the tasks a late watcher
    /// starts from.
    Launched { package_name: String },
}

impl<A, P> TaskEvent<A, P> {
    /// The task the event is about; `None` for an event about an app.
    pub fn task_id(&self) -> Option<i32> {
        match self {
            TaskEvent::Updated(task) => Some(task.task_id),
            TaskEvent::Removed { task_id }
            | TaskEvent::Frames { task_id, .. }
            | TaskEvent::ImeCursor { task_id, .. }
            | TaskEvent::ImeEditor { task_id, .. }
            | TaskEvent::PointerCapture { task_id, .. } => Some(*task_id),
            TaskEvent::WindowKeys(keys) => Some(keys.task_id),
            TaskEvent::App(_)
            | TaskEvent::Installed(_)
            | TaskEvent::PinShortcut(_)
            | TaskEvent::Launched { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name the tests give the guest; a subsystem gives its own.
    const GUEST: &str = "Guest";

    #[test]
    fn nfr12_a_request_that_names_the_guest_names_the_one_it_is_given() {
        let settings = TaskRequest::OpenAppSettings {
            package_name: "com.example".into(),
            page: AppSettingsPage::AspectRatio,
        };
        assert_eq!(
            settings.describe(GUEST),
            "open Guest's aspect ratio page of com.example"
        );
    }

    fn task(task_id: i32, label: &str) -> Task {
        Task {
            task_id,
            bounds: Bounds {
                left: 0,
                top: 0,
                right: 400,
                bottom: 300,
            },
            package_name: "com.example".into(),
            label: label.into(),
            ..Task::default()
        }
    }

    fn resize(task_id: i32, width: u32) -> TaskRequest {
        TaskRequest::Resize {
            task_id,
            width,
            height: 600,
            live: false,
        }
    }

    fn live_resize(task_id: i32, width: u32) -> TaskRequest {
        TaskRequest::Resize {
            task_id,
            width,
            height: 600,
            live: true,
        }
    }

    #[test]
    fn fr4_the_resize_that_ends_a_drag_is_never_dropped_for_a_live_one() {
        // The drag's steps fold into the request that ends it, which reconfigures the task.
        let requests = vec![live_resize(1, 500), live_resize(1, 520), resize(1, 520)];
        assert_eq!(coalesce(requests), vec![resize(1, 520)]);
        // Steps still being dragged fold into the latest one, which stays live.
        let requests = vec![
            live_resize(1, 500),
            live_resize(2, 300),
            live_resize(1, 540),
        ];
        assert_eq!(
            coalesce(requests),
            vec![live_resize(2, 300), live_resize(1, 540)]
        );
        // A new drag that starts before the last one's end was sent ends with its own.
        let requests = vec![resize(1, 520), live_resize(1, 560), resize(1, 580)];
        assert_eq!(coalesce(requests), vec![resize(1, 580)]);
    }

    #[test]
    fn fr4_a_resize_says_in_words_whether_it_is_live() {
        assert_eq!(resize(1, 500).describe(GUEST), "resize task 1 to 500x600");
        assert_eq!(
            live_resize(1, 500).describe(GUEST),
            "resize task 1 to 500x600 while it is dragged"
        );
    }

    #[test]
    fn fr4_only_the_latest_size_of_each_task_is_sent() {
        let requests = vec![
            resize(1, 500),
            resize(2, 300),
            resize(1, 520),
            resize(1, 540),
        ];
        assert_eq!(coalesce(requests), vec![resize(2, 300), resize(1, 540)]);
    }

    #[test]
    fn fr4_a_density_and_its_size_keep_their_order() {
        let density = TaskRequest::SetDensity {
            task_id: 1,
            density_dpi: 320,
            forced: false,
        };
        let requests = vec![
            resize(1, 500),
            TaskRequest::SetDensity {
                task_id: 1,
                density_dpi: 240,
                forced: false,
            },
            density.clone(),
            resize(1, 1000),
        ];
        assert_eq!(coalesce(requests), vec![density, resize(1, 1000)]);
    }

    #[test]
    fn fr4_closes_and_launches_are_never_dropped() {
        let launch = TaskRequest::Launch {
            package_name: "com.example".into(),
        };
        let close = TaskRequest::Close { task_id: 1 };
        let requests = vec![close.clone(), launch.clone(), close.clone(), resize(1, 500)];
        assert_eq!(
            coalesce(requests),
            vec![close.clone(), launch, close, resize(1, 500)]
        );
    }

    #[test]
    fn fr22_only_the_latest_caption_height_of_each_task_is_sent() {
        let caption = |task_id, height| TaskRequest::SetCaption {
            task_id,
            height,
            start_width: 0,
            end_width: 0,
            app_drawn_height: 69,
        };
        let requests = vec![
            caption(1, 31),
            resize(1, 500),
            caption(2, 47),
            caption(1, 62),
        ];
        assert_eq!(
            coalesce(requests),
            vec![resize(1, 500), caption(2, 47), caption(1, 62)]
        );
        assert_eq!(
            caption(3, 62).describe(GUEST),
            "give task 3 a title bar inset of 62 pixels, 69 where its app draws the title bar"
        );
    }

    #[test]
    fn fr10_only_the_latest_word_on_shown_windows_is_sent() {
        let hidden = TaskRequest::WindowsShown { shown: false };
        let shown = TaskRequest::WindowsShown { shown: true };
        let requests = vec![
            hidden.clone(),
            resize(1, 500),
            shown.clone(),
            hidden.clone(),
        ];
        assert_eq!(coalesce(requests), vec![resize(1, 500), hidden]);
        assert_eq!(coalesce(vec![shown.clone()]), vec![shown]);
    }

    #[test]
    fn fr4_a_task_reports_its_size_limit_only_when_it_knows_it() {
        let mut known = task(1, "a");
        assert_eq!(known.max_size(), None);
        known.max_width = 1920;
        assert_eq!(known.max_size(), None);
        known.max_height = 1080;
        assert_eq!(known.max_size(), Some((1920, 1080)));
    }

    #[test]
    fn fr3_bounds_never_give_a_negative_size() {
        let bounds = Bounds {
            left: 10,
            top: 10,
            right: 5,
            bottom: 30,
        };
        assert_eq!(bounds.width(), 0);
        assert_eq!(bounds.height(), 20);
    }
}
