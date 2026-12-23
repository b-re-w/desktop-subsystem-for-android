//! What every host does when an AI agent uses an app: who may, what it sees, and what its
//! input becomes.
//!
//! An agent reads an app's accessibility tree, takes a picture of the app's window and sends
//! the app input, all through the local API and never through the host's own mouse and
//! keyboard, so the owner's pointer and focus stay where they are and the window need not be in
//! front. This module holds the rules for it, without naming any host API:
//!
//! - [`AgentAccess`]: the apps the owner lets agents use, and whether the owner stopped every
//!   agent. Nothing an agent asks of an app the owner did not allow is answered.
//! - [`Gesture`]: a tap, a drag, a swipe, several fingers, the mouse, the wheel, a key or text,
//!   as an agent asks for it; [`Gesture::steps`] turns it into the pointer, key and text events
//!   the guest takes, each at its time from the gesture's start.
//! - [`Space`] and [`View`]: the agent's coordinates (the guest's display pixels, or the
//!   window's) and how they map onto each other, the same for a picture, a node's bounds and a
//!   point the agent presses.
//! - [`CaptureSize`] and [`fit`]: a picture in the guest's pixels as they are, or fitted to the
//!   window's size; [`secure_picture`] is the black picture a secure window gives instead.
//! - [`AgentRecord`]: one line of the record of what agents did, which the owner can read.
//! - [`AgentUses`]: which tasks an agent uses right now, so their windows can say so.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::ime::ImeEvent;
use crate::input::{buttons, PointerAction, PointerEvent, PointerTool};
use crate::keys::{KeyAction, KeyEvent};
use crate::screenshot::Shot;

/// The most fingers one gesture puts down: as many as a touch screen reports.
pub const MAX_FINGERS: usize = 10;

/// The most points one finger's path has, so one request cannot make an endless gesture.
pub const MAX_PATH_POINTS: usize = 1000;

/// The longest gesture, in milliseconds: a long press or a slow drag fits, a stuck finger does
/// not.
pub const MAX_GESTURE_MS: u32 = 60_000;

/// How often a moving finger reports where it is, in milliseconds: about the rate a touch
/// screen reports at, so an app sees a drag as it sees a finger's.
pub const MOVE_EVERY_MS: u32 = 8;

/// How long a tap holds when the agent names no time, in milliseconds.
pub const TAP_MS: u32 = 50;

/// How long a press must hold to be a long press in the guest, plus a margin, when the agent
/// asks for a long press without a time.
pub const LONG_PRESS_MS: u32 = 600;

/// How long a swipe takes when the agent names no time, in milliseconds.
pub const SWIPE_MS: u32 = 300;

/// The most text one text input carries, in characters.
pub const MAX_TEXT_CHARS: usize = 4096;

/// The most records the owner's record of agents keeps; the oldest go first.
pub const MAX_RECORDS: usize = 500;

/// The apps the owner lets agents use, and whether the owner stopped them all. Kept for each
/// user, as the user's settings are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAccess {
    /// Package names, each once, in order.
    #[serde(default)]
    pub allowed: BTreeSet<String>,
    /// Whether the owner stopped every agent: nothing is answered until the owner lets them
    /// go on, whatever app they ask for.
    #[serde(default)]
    pub stopped: bool,
    /// What agents did, oldest first, at most [`MAX_RECORDS`].
    #[serde(default)]
    pub records: Vec<AgentRecord>,
}

/// Why an agent was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The owner stopped every agent.
    Stopped,
    /// The owner has not let agents use this app.
    NotAllowed(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Stopped => write!(
                f,
                "the owner stopped every AI agent; they can let agents go on with \
                 `dsa agent resume`"
            ),
            Refusal::NotAllowed(package) => write!(
                f,
                "the owner has not let AI agents use {package}; they can with \
                 `dsa agent allow {package}`"
            ),
        }
    }
}

impl AgentAccess {
    /// Whether an agent may use `package` now.
    pub fn permits(&self, package: &str) -> Result<(), Refusal> {
        if self.stopped {
            return Err(Refusal::Stopped);
        }
        if package.is_empty() || !self.allowed.contains(package) {
            return Err(Refusal::NotAllowed(package.to_string()));
        }
        Ok(())
    }

    /// Lets agents use `package` (`allowed`) or no longer. True when that changed anything.
    pub fn set_allowed(&mut self, package: &str, allowed: bool) -> bool {
        if allowed {
            self.allowed.insert(package.to_string())
        } else {
            self.allowed.remove(package)
        }
    }

    /// Keeps `record`, dropping the oldest past [`MAX_RECORDS`].
    pub fn record(&mut self, record: AgentRecord) {
        self.records.push(record);
        let over = self.records.len().saturating_sub(MAX_RECORDS);
        self.records.drain(..over);
    }
}

/// One thing an agent did, or was refused, as the owner reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    /// When, as the local time the service writes in its log ("2026-12-23 14:30:22").
    pub at: String,
    /// Who asked: the account the local API saw, and the program when the host tells it.
    pub caller: String,
    pub package: String,
    pub task_id: i32,
    /// What it did, in a few words ("tap at 120,300", "read the tree", "took a picture").
    pub what: String,
    /// Why it was refused, or empty when it was done.
    #[serde(default)]
    pub refused: String,
}

/// The coordinates an agent gives and gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Space {
    /// The guest's display pixels, (0, 0) the task's top left: what a picture of
    /// [`CaptureSize::Android`] shows.
    #[default]
    Android,
    /// The window's pixels, (0, 0) the top left of the app's content: what a picture of
    /// [`CaptureSize::Window`] shows.
    Window,
}

/// A task as the agent sees it: its size in the guest's pixels and the scale its window shows
/// it at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub width: u32,
    pub height: u32,
    /// Window pixels per guest pixel; 1 when the window shows the task as it is.
    pub scale: f32,
}

impl View {
    /// A view whose scale is a ratio of window to guest pixels, as the compositor keeps it.
    /// A ratio that is no scale (a zero) is 1.
    pub fn new(width: u32, height: u32, scale: (u32, u32)) -> View {
        let scale = if scale.0 == 0 || scale.1 == 0 {
            1.0
        } else {
            scale.0 as f32 / scale.1 as f32
        };
        View {
            width,
            height,
            scale,
        }
    }

    /// The size of the app's content in the window.
    pub fn window_size(&self) -> (u32, u32) {
        (
            ((self.width as f32 * self.scale).round() as u32).max(1),
            ((self.height as f32 * self.scale).round() as u32).max(1),
        )
    }

    /// `point` of `space` in the guest's pixels.
    pub fn to_android(&self, space: Space, point: (f32, f32)) -> (f32, f32) {
        match space {
            Space::Android => point,
            Space::Window => (point.0 / self.scale, point.1 / self.scale),
        }
    }

    /// `point` in the guest's pixels, in `space`.
    pub fn from_android(&self, space: Space, point: (f32, f32)) -> (f32, f32) {
        match space {
            Space::Android => point,
            Space::Window => (point.0 * self.scale, point.1 * self.scale),
        }
    }

    /// Whether `point` of `space` lies on the task.
    pub fn contains(&self, space: Space, point: (f32, f32)) -> bool {
        let (x, y) = self.to_android(space, point);
        x.is_finite()
            && y.is_finite()
            && x >= 0.0
            && y >= 0.0
            && x < self.width as f32
            && y < self.height as f32
    }
}

/// The size a picture of an app comes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureSize {
    /// The guest's pixels as they are.
    #[default]
    Android,
    /// Fitted to the size of the app's content in its window.
    Window,
}

/// `shot`, in the guest's pixels, in the size `size` asks for in `view`.
pub fn fit(shot: Shot, size: CaptureSize, view: &View) -> Shot {
    match size {
        CaptureSize::Android => shot,
        CaptureSize::Window => {
            let (width, height) = view.window_size();
            scale_shot(&shot, width, height)
        }
    }
}

/// `shot` resized to `width` by `height`, each pixel the area it covers averaged, or the pixel
/// under it when the picture grows.
pub fn scale_shot(shot: &Shot, width: u32, height: u32) -> Shot {
    if (shot.width, shot.height) == (width, height) || shot.width == 0 || shot.height == 0 {
        return shot.clone();
    }
    let (sw, sh) = (shot.width as usize, shot.height as usize);
    let (dw, dh) = (width.max(1) as usize, height.max(1) as usize);
    let mut rgba = vec![0u8; dw * dh * 4];
    for y in 0..dh {
        let y0 = y * sh / dh;
        let y1 = ((y + 1) * sh / dh).max(y0 + 1).min(sh);
        for x in 0..dw {
            let x0 = x * sw / dw;
            let x1 = ((x + 1) * sw / dw).max(x0 + 1).min(sw);
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let at = (sy * sw + sx) * 4;
                    for (channel, total) in sum.iter_mut().enumerate() {
                        *total += u32::from(shot.rgba[at + channel]);
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            let at = (y * dw + x) * 4;
            for channel in 0..4 {
                rgba[at + channel] = (sum[channel] / count) as u8;
            }
        }
    }
    Shot {
        width: dw as u32,
        height: dh as u32,
        rgba,
    }
}

/// The picture a window that shows a secure screen gives: black, opaque, its size, as the
/// guest's own screenshots give it.
pub fn secure_picture(width: u32, height: u32) -> Shot {
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[3] = 0xff;
    }
    Shot {
        width,
        height,
        rgba,
    }
}

/// Which mouse button a click presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Primary,
    Secondary,
    Tertiary,
}

impl MouseButton {
    fn bits(self) -> u32 {
        match self {
            MouseButton::Primary => buttons::PRIMARY,
            MouseButton::Secondary => buttons::SECONDARY,
            MouseButton::Tertiary => buttons::TERTIARY,
        }
    }
}

/// What an agent asks an app to take, in the coordinates of a [`Space`].
#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    /// A finger down at a point and up after `hold_ms` (0 for a tap of [`TAP_MS`]).
    Tap { at: (f32, f32), hold_ms: u32 },
    /// One finger along `path`, down at its first point and up at its last, in `duration_ms`.
    /// A drag and a swipe are both this.
    Drag {
        path: Vec<(f32, f32)>,
        duration_ms: u32,
    },
    /// Several fingers, each along its own path, all down together and up together after
    /// `duration_ms`: a pinch is two fingers moving toward or away from each other.
    Fingers {
        paths: Vec<Vec<(f32, f32)>>,
        duration_ms: u32,
    },
    /// The mouse moved over the app to a point, no button held.
    MouseMove { to: (f32, f32) },
    /// A mouse button pressed and released at a point: the secondary one is a right click.
    Click { at: (f32, f32), button: MouseButton },
    /// The wheel turned with the mouse at a point, in notches: positive `dy` scrolls up,
    /// positive `dx` right.
    Wheel { at: (f32, f32), dx: f32, dy: f32 },
    /// Keys pressed together in order and released in the reverse order (the guest's key
    /// codes; a modifier first).
    Keys { codes: Vec<u32> },
    /// Text typed into the focused editor, any script, as the host's input method commits it.
    Text { text: String },
}

/// One event of a gesture, `at_ms` after the gesture began.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub at_ms: u32,
    pub input: Input,
}

/// An event the guest takes.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Pointer(PointerEvent),
    Key(KeyEvent),
    Text(ImeEvent),
}

impl Gesture {
    /// What the gesture does, in a few words, for the record the owner reads.
    pub fn describe(&self) -> String {
        let point = |(x, y): (f32, f32)| format!("{},{}", x.round(), y.round());
        match self {
            Gesture::Tap { at, hold_ms } if *hold_ms >= LONG_PRESS_MS => {
                format!("long press at {} for {hold_ms} ms", point(*at))
            }
            Gesture::Tap { at, .. } => format!("tap at {}", point(*at)),
            Gesture::Drag { path, duration_ms } => format!(
                "drag from {} to {} in {duration_ms} ms",
                path.first().map(|p| point(*p)).unwrap_or_default(),
                path.last().map(|p| point(*p)).unwrap_or_default()
            ),
            Gesture::Fingers { paths, duration_ms } => {
                format!("{} fingers in {duration_ms} ms", paths.len())
            }
            Gesture::MouseMove { to } => format!("mouse to {}", point(*to)),
            Gesture::Click { at, button } => match button {
                MouseButton::Primary => format!("click at {}", point(*at)),
                MouseButton::Secondary => format!("right click at {}", point(*at)),
                MouseButton::Tertiary => format!("middle click at {}", point(*at)),
            },
            Gesture::Wheel { at, dx, dy } => format!("wheel {dx},{dy} at {}", point(*at)),
            Gesture::Keys { codes } => format!("keys {codes:?}"),
            // The text itself is not recorded: it may be a password the owner asked for.
            Gesture::Text { text } => format!("{} characters of text", text.chars().count()),
        }
    }

    /// Checks the gesture against the limits and `view`, before anything of it is sent.
    pub fn check(&self, space: Space, view: &View) -> Result<(), String> {
        let on = |point: (f32, f32)| {
            if view.contains(space, point) {
                Ok(())
            } else {
                Err(format!(
                    "{},{} is outside the app, which is {}x{} {}",
                    point.0,
                    point.1,
                    match space {
                        Space::Android => view.width,
                        Space::Window => view.window_size().0,
                    },
                    match space {
                        Space::Android => view.height,
                        Space::Window => view.window_size().1,
                    },
                    match space {
                        Space::Android => "Android pixels",
                        Space::Window => "window pixels",
                    }
                ))
            }
        };
        let path = |path: &Vec<(f32, f32)>| {
            if path.is_empty() || path.len() > MAX_PATH_POINTS {
                return Err(format!(
                    "a path has 1 to {MAX_PATH_POINTS} points, not {}",
                    path.len()
                ));
            }
            path.iter().try_for_each(|point| on(*point))
        };
        let time = |ms: u32| {
            if ms > MAX_GESTURE_MS {
                Err(format!(
                    "a gesture takes at most {MAX_GESTURE_MS} ms, not {ms}"
                ))
            } else {
                Ok(())
            }
        };
        match self {
            Gesture::Tap { at, hold_ms } => {
                on(*at)?;
                time(*hold_ms)
            }
            Gesture::Drag {
                path: p,
                duration_ms,
            } => {
                path(p)?;
                time(*duration_ms)
            }
            Gesture::Fingers { paths, duration_ms } => {
                if paths.is_empty() || paths.len() > MAX_FINGERS {
                    return Err(format!(
                        "a gesture has 1 to {MAX_FINGERS} fingers, not {}",
                        paths.len()
                    ));
                }
                paths.iter().try_for_each(path)?;
                time(*duration_ms)
            }
            Gesture::MouseMove { to } => on(*to),
            Gesture::Click { at, .. } => on(*at),
            Gesture::Wheel { at, dx, dy } => {
                if !dx.is_finite() || !dy.is_finite() {
                    return Err("the wheel turns by a number of notches".into());
                }
                on(*at)
            }
            Gesture::Keys { codes } => {
                if codes.is_empty() || codes.len() > crate::keys::MAX_PRESSED_KEYS {
                    return Err(format!(
                        "press 1 to {} keys together, not {}",
                        crate::keys::MAX_PRESSED_KEYS,
                        codes.len()
                    ));
                }
                Ok(())
            }
            Gesture::Text { text } => {
                let count = text.chars().count();
                if count == 0 || count > MAX_TEXT_CHARS {
                    return Err(format!(
                        "text has 1 to {MAX_TEXT_CHARS} characters, not {count}"
                    ));
                }
                Ok(())
            }
        }
    }

    /// The events of the gesture for task `task_id`, in the order and at the times the guest
    /// takes them, positions in the guest's pixels. Key events carry `time_ms` (the host's
    /// clock when the gesture began) plus their offset.
    pub fn steps(&self, task_id: i32, space: Space, view: &View, time_ms: u32) -> Vec<Step> {
        let android = |point: (f32, f32)| view.to_android(space, point);
        let mut steps = Vec::new();
        match self {
            Gesture::Tap { at, hold_ms } => {
                let hold = if *hold_ms == 0 { TAP_MS } else { *hold_ms };
                fingers(task_id, &[vec![android(*at)]], hold, &mut steps);
            }
            Gesture::Drag { path, duration_ms } => {
                let path: Vec<_> = path.iter().map(|p| android(*p)).collect();
                let duration = if *duration_ms == 0 {
                    SWIPE_MS
                } else {
                    *duration_ms
                };
                fingers(task_id, &[path], duration, &mut steps);
            }
            Gesture::Fingers { paths, duration_ms } => {
                let paths: Vec<Vec<_>> = paths
                    .iter()
                    .map(|path| path.iter().map(|p| android(*p)).collect())
                    .collect();
                let duration = if *duration_ms == 0 {
                    SWIPE_MS
                } else {
                    *duration_ms
                };
                fingers(task_id, &paths, duration, &mut steps);
            }
            Gesture::MouseMove { to } => steps.push(Step {
                at_ms: 0,
                input: Input::Pointer(PointerEvent::new(
                    task_id,
                    PointerAction::HoverMove,
                    PointerTool::Mouse,
                    android(*to),
                )),
            }),
            Gesture::Click { at, button } => {
                let at = android(*at);
                let mouse = |action, held| {
                    let mut event = PointerEvent::new(task_id, action, PointerTool::Mouse, at);
                    event.buttons = held;
                    event.pressure = if held == 0 { 0.0 } else { 1.0 };
                    event
                };
                steps.push(Step {
                    at_ms: 0,
                    input: Input::Pointer(mouse(PointerAction::HoverMove, 0)),
                });
                steps.push(Step {
                    at_ms: 0,
                    input: Input::Pointer(mouse(PointerAction::Down, button.bits())),
                });
                steps.push(Step {
                    at_ms: TAP_MS,
                    input: Input::Pointer(mouse(PointerAction::Up, 0)),
                });
            }
            Gesture::Wheel { at, dx, dy } => {
                let at = android(*at);
                steps.push(Step {
                    at_ms: 0,
                    input: Input::Pointer(PointerEvent::new(
                        task_id,
                        PointerAction::HoverMove,
                        PointerTool::Mouse,
                        at,
                    )),
                });
                let mut wheel =
                    PointerEvent::new(task_id, PointerAction::Scroll, PointerTool::Mouse, at);
                wheel.scroll_x = *dx;
                wheel.scroll_y = *dy;
                steps.push(Step {
                    at_ms: 0,
                    input: Input::Pointer(wheel),
                });
            }
            Gesture::Keys { codes } => {
                let mut meta = 0;
                for code in codes {
                    meta |= crate::keys::meta::of_modifier(*code);
                    steps.push(Step {
                        at_ms: 0,
                        input: Input::Key(KeyEvent {
                            task_id,
                            action: KeyAction::Down,
                            key_code: *code,
                            repeat_count: 0,
                            meta_state: meta,
                            event_time_ms: time_ms,
                            canceled: false,
                        }),
                    });
                }
                for code in codes.iter().rev() {
                    meta &= !crate::keys::meta::of_modifier(*code);
                    steps.push(Step {
                        at_ms: TAP_MS,
                        input: Input::Key(KeyEvent {
                            task_id,
                            action: KeyAction::Up,
                            key_code: *code,
                            repeat_count: 0,
                            meta_state: meta,
                            event_time_ms: time_ms.wrapping_add(TAP_MS),
                            canceled: false,
                        }),
                    });
                }
            }
            Gesture::Text { text } => steps.push(Step {
                at_ms: 0,
                input: Input::Text(ImeEvent::Commit {
                    task_id,
                    text: text.clone(),
                }),
            }),
        }
        steps
    }
}

/// The touch events of fingers that go down together at the first point of their paths, move
/// along them over `duration_ms` and lift together at the last points.
fn fingers(task_id: i32, paths: &[Vec<(f32, f32)>], duration_ms: u32, out: &mut Vec<Step>) {
    let touch = |id: usize, action, at| {
        let mut event = PointerEvent::new(task_id, action, PointerTool::Touch, at);
        event.pointer_id = id as u32;
        event.pressure = if action == PointerAction::Up {
            0.0
        } else {
            1.0
        };
        event
    };
    for (id, path) in paths.iter().enumerate() {
        out.push(Step {
            at_ms: 0,
            input: Input::Pointer(touch(id, PointerAction::Down, path[0])),
        });
    }
    let moving = paths.iter().any(|path| path.len() > 1);
    if moving {
        let mut at = MOVE_EVERY_MS.min(duration_ms.max(1));
        loop {
            let done = at >= duration_ms;
            let progress = if duration_ms == 0 {
                1.0
            } else {
                (at.min(duration_ms) as f32) / duration_ms as f32
            };
            for (id, path) in paths.iter().enumerate() {
                out.push(Step {
                    at_ms: at.min(duration_ms),
                    input: Input::Pointer(touch(id, PointerAction::Move, along(path, progress))),
                });
            }
            if done {
                break;
            }
            at += MOVE_EVERY_MS;
        }
    }
    for (id, path) in paths.iter().enumerate() {
        out.push(Step {
            at_ms: duration_ms,
            input: Input::Pointer(touch(
                id,
                PointerAction::Up,
                *path.last().unwrap_or(&path[0]),
            )),
        });
    }
}

/// The point `progress` (0 to 1) of the way along `path`, by its length.
fn along(path: &[(f32, f32)], progress: f32) -> (f32, f32) {
    if path.len() == 1 {
        return path[0];
    }
    let length = |a: (f32, f32), b: (f32, f32)| ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    let total: f32 = path.windows(2).map(|w| length(w[0], w[1])).sum();
    if total == 0.0 {
        return path[0];
    }
    let mut left = total * progress.clamp(0.0, 1.0);
    for w in path.windows(2) {
        let piece = length(w[0], w[1]);
        if left <= piece && piece > 0.0 {
            let t = left / piece;
            return (
                w[0].0 + (w[1].0 - w[0].0) * t,
                w[0].1 + (w[1].1 - w[0].1) * t,
            );
        }
        left -= piece;
    }
    *path.last().unwrap_or(&path[0])
}

/// The tasks an agent uses right now, counted, so the window of each can say so while any
/// agent is at work in it and stop saying so when the last one is done.
#[derive(Debug, Default)]
pub struct AgentUses {
    tasks: HashMap<i32, u32>,
}

impl AgentUses {
    /// An agent began using `task_id`. True when it is the first, so the window starts saying
    /// so.
    pub fn begin(&mut self, task_id: i32) -> bool {
        let count = self.tasks.entry(task_id).or_default();
        *count += 1;
        *count == 1
    }

    /// An agent is done with `task_id`. True when it was the last, so the window stops saying
    /// so.
    pub fn end(&mut self, task_id: i32) -> bool {
        match self.tasks.get_mut(&task_id) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => {
                self.tasks.remove(&task_id);
                true
            }
            None => false,
        }
    }

    /// Whether an agent uses `task_id` now.
    pub fn in_use(&self, task_id: i32) -> bool {
        self.tasks.contains_key(&task_id)
    }

    /// The tasks agents use now.
    pub fn tasks(&self) -> Vec<i32> {
        let mut tasks: Vec<i32> = self.tasks.keys().copied().collect();
        tasks.sort_unstable();
        tasks
    }
}

/// The frame a task's window showed, read for an agent's picture, as the window manager gives
/// it to the service: a PNG of the app's content in the task's pixels and the scale the window
/// shows it at; or that no window shows the task, or why the frame could not be read. A frame
/// not known to hold no secure layer comes as its size alone, without the picture.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrameCapture {
    pub capture_id: u64,
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Window pixels per task pixels, as a ratio.
    pub scale: (u32, u32),
    /// Whether the frame is known to hold no secure layer.
    pub no_secure_layer: bool,
    pub no_window: bool,
    pub error: String,
}

impl FrameCapture {
    /// The answer for a task no window shows.
    pub fn no_window(capture_id: u64) -> FrameCapture {
        FrameCapture {
            capture_id,
            no_window: true,
            ..FrameCapture::default()
        }
    }

    /// The answer for a frame that shows a secure screen, or may: its size and scale, and no
    /// picture.
    pub fn secure(capture_id: u64, size: (u32, u32), scale: (u32, u32)) -> FrameCapture {
        FrameCapture {
            capture_id,
            width: size.0,
            height: size.1,
            scale,
            ..FrameCapture::default()
        }
    }

    /// The scale as one number: window pixels per task pixel, 1 when the ratio is no scale.
    pub fn scale_factor(&self) -> f32 {
        View::new(self.width, self.height, self.scale).scale
    }
}

/// The title a window shows while an agent uses its app: the app's own, then a mark the owner
/// recognizes in the taskbar and the title bar alike.
pub fn marked_title(title: &str, in_use: bool, mark: &str) -> String {
    if in_use {
        format!("{title} ({mark})")
    } else {
        title.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View::new(1000, 2000, (1, 2))
    }

    #[test]
    fn fr45_an_app_the_owner_did_not_allow_is_refused() {
        let mut access = AgentAccess::default();
        assert_eq!(
            access.permits("com.example"),
            Err(Refusal::NotAllowed("com.example".into()))
        );
        assert!(access.set_allowed("com.example", true));
        assert_eq!(access.permits("com.example"), Ok(()));
        assert_eq!(
            access.permits("com.other"),
            Err(Refusal::NotAllowed("com.other".into()))
        );
        assert!(access.set_allowed("com.example", false));
        assert!(access.permits("com.example").is_err());
    }

    #[test]
    fn fr45_the_owner_stops_every_agent() {
        let mut access = AgentAccess::default();
        access.set_allowed("com.example", true);
        access.stopped = true;
        assert_eq!(access.permits("com.example"), Err(Refusal::Stopped));
        access.stopped = false;
        assert_eq!(access.permits("com.example"), Ok(()));
    }

    #[test]
    fn fr45_the_record_keeps_the_newest() {
        let mut access = AgentAccess::default();
        for n in 0..MAX_RECORDS + 3 {
            access.record(AgentRecord {
                at: String::new(),
                caller: String::new(),
                package: "p".into(),
                task_id: n as i32,
                what: String::new(),
                refused: String::new(),
            });
        }
        assert_eq!(access.records.len(), MAX_RECORDS);
        assert_eq!(access.records[0].task_id, 3);
    }

    #[test]
    fn fr45_access_survives_its_file() {
        let mut access = AgentAccess::default();
        access.set_allowed("com.example", true);
        let text = serde_json::to_string(&access).unwrap();
        assert_eq!(serde_json::from_str::<AgentAccess>(&text).unwrap(), access);
        assert_eq!(
            serde_json::from_str::<AgentAccess>("{}").unwrap(),
            AgentAccess::default()
        );
    }

    #[test]
    fn fr45_window_and_android_coordinates_map_with_the_scale() {
        let view = view();
        assert_eq!(view.window_size(), (500, 1000));
        assert_eq!(
            view.to_android(Space::Window, (100.0, 50.0)),
            (200.0, 100.0)
        );
        assert_eq!(
            view.from_android(Space::Window, (200.0, 100.0)),
            (100.0, 50.0)
        );
        assert_eq!(view.to_android(Space::Android, (7.0, 9.0)), (7.0, 9.0));
        assert!(view.contains(Space::Window, (499.0, 999.0)));
        assert!(!view.contains(Space::Window, (500.0, 10.0)));
        assert!(!view.contains(Space::Android, (-1.0, 10.0)));
    }

    #[test]
    fn fr45_a_secure_window_gives_a_black_picture_of_its_size() {
        let shot = secure_picture(3, 2);
        assert_eq!((shot.width, shot.height), (3, 2));
        assert!(shot
            .rgba
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 0xff]));
    }

    #[test]
    fn fr45_a_picture_fits_the_window_size_when_asked() {
        let shot = Shot {
            width: 4,
            height: 2,
            rgba: [[10u8, 20, 30, 255]; 8].concat(),
        };
        let view = View::new(4, 2, (1, 2));
        let fitted = fit(shot.clone(), CaptureSize::Window, &view);
        assert_eq!((fitted.width, fitted.height), (2, 1));
        assert_eq!(&fitted.rgba[..4], &[10, 20, 30, 255]);
        assert_eq!(fit(shot.clone(), CaptureSize::Android, &view), shot);
    }

    #[test]
    fn fr45_a_tap_is_a_finger_down_and_up_at_the_point() {
        let steps = Gesture::Tap {
            at: (100.0, 50.0),
            hold_ms: 0,
        }
        .steps(7, Space::Window, &view(), 0);
        assert_eq!(steps.len(), 2);
        let Input::Pointer(down) = &steps[0].input else {
            panic!()
        };
        assert_eq!(down.action, PointerAction::Down);
        assert_eq!(down.tool, PointerTool::Touch);
        assert_eq!((down.x, down.y, down.task_id), (200.0, 100.0, 7));
        assert_eq!(steps[1].at_ms, TAP_MS);
    }

    #[test]
    fn fr45_a_drag_moves_along_its_path_in_its_time() {
        let steps = Gesture::Drag {
            path: vec![(0.0, 0.0), (100.0, 0.0)],
            duration_ms: 80,
        }
        .steps(1, Space::Android, &view(), 0);
        let Input::Pointer(last_move) = &steps[steps.len() - 2].input else {
            panic!()
        };
        assert_eq!(last_move.action, PointerAction::Move);
        assert_eq!((last_move.x, last_move.y), (100.0, 0.0));
        assert!(steps.windows(2).all(|w| w[0].at_ms <= w[1].at_ms));
        assert_eq!(steps.last().unwrap().at_ms, 80);
    }

    #[test]
    fn fr45_a_pinch_puts_two_fingers_down_with_their_own_ids() {
        let steps = Gesture::Fingers {
            paths: vec![
                vec![(400.0, 1000.0), (100.0, 1000.0)],
                vec![(600.0, 1000.0), (900.0, 1000.0)],
            ],
            duration_ms: 100,
        }
        .steps(1, Space::Android, &view(), 0);
        let downs: Vec<u32> = steps
            .iter()
            .filter_map(|step| match &step.input {
                Input::Pointer(e) if e.action == PointerAction::Down => Some(e.pointer_id),
                _ => None,
            })
            .collect();
        assert_eq!(downs, [0, 1]);
    }

    #[test]
    fn fr45_a_right_click_holds_the_secondary_button() {
        let steps = Gesture::Click {
            at: (1.0, 1.0),
            button: MouseButton::Secondary,
        }
        .steps(1, Space::Android, &view(), 0);
        let Input::Pointer(down) = &steps[1].input else {
            panic!()
        };
        assert_eq!(down.tool, PointerTool::Mouse);
        assert_eq!(down.buttons, buttons::SECONDARY);
    }

    #[test]
    fn fr45_the_wheel_and_the_mouse_move_without_touching() {
        let steps = Gesture::Wheel {
            at: (1.0, 1.0),
            dx: 0.0,
            dy: -2.0,
        }
        .steps(1, Space::Android, &view(), 0);
        let Input::Pointer(wheel) = &steps[1].input else {
            panic!()
        };
        assert_eq!(wheel.action, PointerAction::Scroll);
        assert_eq!(wheel.scroll_y, -2.0);
        let moved = Gesture::MouseMove { to: (3.0, 4.0) }.steps(1, Space::Android, &view(), 0);
        let Input::Pointer(hover) = &moved[0].input else {
            panic!()
        };
        assert_eq!(hover.action, PointerAction::HoverMove);
    }

    #[test]
    fn fr45_text_is_committed_whole_and_not_recorded() {
        let gesture = Gesture::Text {
            text: "안녕하세요".into(),
        };
        let steps = gesture.steps(1, Space::Android, &view(), 0);
        assert_eq!(
            steps[0].input,
            Input::Text(ImeEvent::Commit {
                task_id: 1,
                text: "안녕하세요".into()
            })
        );
        assert!(!gesture.describe().contains("안녕"));
    }

    #[test]
    fn fr45_keys_go_down_in_order_and_up_in_reverse() {
        let steps = Gesture::Keys {
            codes: vec![crate::keys::keycode::CTRL_LEFT, crate::keys::keycode::A],
        }
        .steps(1, Space::Android, &view(), 0);
        let codes: Vec<(KeyAction, u32)> = steps
            .iter()
            .filter_map(|step| match &step.input {
                Input::Key(key) => Some((key.action, key.key_code)),
                _ => None,
            })
            .collect();
        use crate::keys::keycode::{A, CTRL_LEFT};
        assert_eq!(
            codes,
            [
                (KeyAction::Down, CTRL_LEFT),
                (KeyAction::Down, A),
                (KeyAction::Up, A),
                (KeyAction::Up, CTRL_LEFT)
            ]
        );
    }

    #[test]
    fn fr45_a_gesture_off_the_app_or_too_long_is_refused() {
        let view = view();
        assert!(Gesture::Tap {
            at: (1000.0, 1.0),
            hold_ms: 0
        }
        .check(Space::Android, &view)
        .is_err());
        assert!(Gesture::Tap {
            at: (1.0, 1.0),
            hold_ms: MAX_GESTURE_MS + 1
        }
        .check(Space::Android, &view)
        .is_err());
        assert!(Gesture::Fingers {
            paths: vec![vec![(1.0, 1.0)]; MAX_FINGERS + 1],
            duration_ms: 10
        }
        .check(Space::Android, &view)
        .is_err());
        assert!(Gesture::Tap {
            at: (1.0, 1.0),
            hold_ms: 0
        }
        .check(Space::Android, &view)
        .is_ok());
    }

    #[test]
    fn fr45_agent_use_marks_a_window_from_the_first_to_the_last() {
        let mut uses = AgentUses::default();
        assert!(uses.begin(4));
        assert!(!uses.begin(4));
        assert!(!uses.end(4));
        assert!(uses.in_use(4));
        assert!(uses.end(4));
        assert!(!uses.in_use(4));
        assert!(!uses.end(4));
        assert_eq!(marked_title("Calc", true, "AI agent"), "Calc (AI agent)");
        assert_eq!(marked_title("Calc", false, "AI agent"), "Calc");
    }
}
