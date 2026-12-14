//! Which window each guest task has: the sizes a task's window opens at, and the changes the
//! platform's windows carry out ([`WindowChange`]). The rest of the rules still live in the
//! subsystem and join these as they move.

use super::caption::CaptionTone;
use super::window_mode::WindowMode;
use super::window_sizing::Scale;
use crate::tasks::Bounds;

/// What the platform's windows must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowChange {
    /// Open a window for the task, with a client area of `width` x `height` pixels.
    Open {
        task_id: i32,
        /// The package of the task's app, whose window host opens the window.
        package_name: String,
        title: String,
        width: u32,
        height: u32,
        /// Whether the task has input focus in the guest, so the window opens active.
        focused: bool,
    },
    /// The title of the task's window changed.
    Retitle { task_id: i32, title: String },
    /// The window's client area takes this size: the guest resized the task on its own, or
    /// did not take the size the window asked for.
    Resize {
        task_id: i32,
        width: u32,
        height: u32,
    },
    /// The window turns to a client area of `width` x `height` pixels, the orientation its
    /// task's top activity declares, or back from it once that activity has finished: it keeps
    /// its centre, and fits its monitor's work area.
    Turn {
        task_id: i32,
        width: u32,
        height: u32,
    },
    /// Close the task's window.
    Close { task_id: i32 },
    /// The task's size in the guest, which the window measures its pointer input in, and the
    /// largest and smallest client areas the guest gives it. It changes with every size the
    /// window asks for, without the window itself changing. `scale` is how large the window
    /// shows each of the task's pixels (window pixels per task pixels): 1:1, except for a task
    /// that keeps its density on a monitor of another scale, whose window shows its frames
    /// and measures its pointer input at that scale. Comes again after every `Resize`.
    TaskSize {
        task_id: i32,
        width: u32,
        height: u32,
        max: Option<(u32, u32)>,
        min: Option<(u32, u32)>,
        scale: Scale,
    },
    /// The cursor of the editor focused in the task is here, in the window's client pixels:
    /// the window puts its input method's windows beside it. Comes again when the window
    /// shows its task at a new scale.
    ImeCursor {
        task_id: i32,
        cursor: crate::ime::ImeCursor,
    },
    /// The editor focused in the task is this: the window's input method reads the editor's
    /// kind and its text around the selection from it.
    ImeEditor {
        task_id: i32,
        editor: crate::ime::ImeEditor,
    },
    /// Whether a view of the task's app holds pointer capture: while it does and the window is
    /// the active one, the window hides the pointer, keeps it inside and sends the mouse's own
    /// motion ([`crate::pointer_lock`]). Comes with every change, and after the window's
    /// [`WindowChange::Open`] for a task that holds it already.
    PointerCapture { task_id: i32, captured: bool },
    /// Keys the subsystem's command line presses in the window (`down`), or releases: the
    /// window runs them through its app's key map as the keyboard's keys, without activating
    /// itself. The window answers a press (`down`) with how it took them
    /// (`FromHost::KeysAnswered`).
    Keys {
        task_id: i32,
        key_codes: Vec<u32>,
        down: bool,
        press_id: u64,
    },
    /// The tone the app asked its status bar's icons to take, which the window's caption
    /// buttons take, or `None` when the app expressed nothing and the window reads the tone
    /// from the pixels under its band ([`super::caption::shown_tone`]). Comes with every
    /// window that opens, and whenever the app's status bar changes tone.
    CaptionTone {
        task_id: i32,
        tone: Option<CaptionTone>,
    },
    /// How the window is shown (as the app asks), and whether the user may resize it (as the
    /// user's settings for the app say), and whether the pointer at the top edge brings out its
    /// title bar while it fills its monitor (as the user's settings say,
    /// [`crate::app_windows::top_edge_reveals`]). Comes with a window that opens unless it is
    /// an ordinary resizable one without the top edge reveal, and with every change.
    Mode {
        task_id: i32,
        mode: WindowMode,
        resizable: bool,
        top_edge_reveal: bool,
    },
    /// Whether the app draws its own title bar, and where its controls are in the band, in
    /// the window's client pixels (the task's at the window's scale). Comes with a window that
    /// opens for an app that draws its own, with every change, and with a new scale.
    ///
    /// `below` says the task's app starts below the title bar, as the user chose for the app:
    /// the window paints its band itself, opaque, in the color the app's frame has there
    /// ([`super::caption::below_title_bar_sample`]). Such a window is never `app_drawn`.
    ///
    /// `forced` says, only with `app_drawn`, that the task's app has the title bar contract
    /// forced on it, as the guest said ([`Task::title_bar_contract_forced`]): the window draws
    /// no icon cell ([`super::caption::AppTitleBar::forced`]).
    CaptionMode {
        task_id: i32,
        app_drawn: bool,
        interactive: Vec<Bounds>,
        below: bool,
        forced: bool,
    },
    /// Whether the task has somewhere to go back to, so the title bar shows a back arrow in
    /// the place of the app's icon. Comes with a window that opens past its first screen, and
    /// with every change.
    CaptionBack { task_id: i32, back: bool },
    /// The window opened for task `task_id` shows task `shown_task_id` from now on: a task
    /// that took the window over after a GPU reset. The window keeps its ID; what it sends the
    /// guest itself goes to the task it shows. The task rules never make it; it comes from the
    /// subsystem's GPU reset rules, by window ID.
    ShownTask { task_id: i32, shown_task_id: i32 },
    /// Where the app has the overlay the window shows (the top left corner of its surface on
    /// the guest's display, and the display's size), and whether the overlay may take the
    /// keyboard focus and takes pointer input. Comes with a window that opens for an app
    /// overlay window, after its [`WindowChange::Mode`], and with every change, as when the
    /// app moves the overlay. The window host places the window from it
    /// ([`super::overlay_windows`]). `owner_task_id` is the task whose window owns the overlay's
    /// window, for a dialog of the system about that task; 0 for any other overlay.
    Overlay {
        task_id: i32,
        left: i32,
        top: i32,
        display: (u32, u32),
        focusable: bool,
        touchable: bool,
        owner_task_id: i32,
    },
}

/// The size a window opens at when the guest reports a task without a size.
pub const DEFAULT_WINDOW_SIZE: (u32, u32) = (480, 800);

/// The client area size of a task's window, in pixels: the task's size on the guest's
/// display, or [`DEFAULT_WINDOW_SIZE`] when the guest gave none.
pub fn window_size(bounds: &Bounds) -> (u32, u32) {
    match (bounds.width(), bounds.height()) {
        (0, _) | (_, 0) => DEFAULT_WINDOW_SIZE,
        size => size,
    }
}

/// The largest size of the same shape as `size` that fits in `area`, or `size` itself when it
/// fits already. A task taller than the screen opens smaller rather than off the screen, and
/// its frames keep their proportions.
pub fn fit_within(size: (u32, u32), area: (u32, u32)) -> (u32, u32) {
    let (width, height) = size;
    let (max_width, max_height) = (area.0.max(1), area.1.max(1));
    if width <= max_width && height <= max_height {
        return size;
    }
    let scale = f64::min(
        f64::from(max_width) / f64::from(width.max(1)),
        f64::from(max_height) / f64::from(height.max(1)),
    );
    let fit = |length: u32, max: u32| ((f64::from(length) * scale).round() as u32).clamp(1, max);
    (fit(width, max_width), fit(height, max_height))
}
