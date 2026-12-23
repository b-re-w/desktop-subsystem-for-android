//! Pointer input asked for as a whole (a press, a drag, a pinch, the wheel) rather than event by
//! event, as `dsa tap`, `dsa drag`, `dsa move` and `dsa scroll` ask for it.
//!
//! - [`Gesture`]: what is asked; [`Gesture::steps`] turns it into the pointer events the guest
//!   takes, each at its time from the gesture's start. They go to the app's task through the
//!   stream of input every window uses, never through the host's own mouse, so the user's
//!   pointer and focus stay where they are and the window need not be in front.
//! - [`Space`] and [`View`]: the two coordinate systems a point is given in (the guest's display
//!   pixels, or the window's) and how they map onto each other, the same for a picture of the
//!   window, a node's bounds and a point that is pressed.

use crate::input::{buttons, PointerAction, PointerEvent, PointerTool};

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

/// How long a press is held when no time is given, in milliseconds: about as long as a quick
/// click.
pub const PRESS_MS: u32 = 60;

/// How long a drag takes when no time is given, in milliseconds.
pub const DRAG_MS: u32 = 300;

/// The coordinates a point of an app's window is given in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Space {
    /// The guest's display pixels, (0, 0) the task's top left: what a picture of
    /// [`ScreenshotSize::Android`](crate::screenshot::ScreenshotSize::Android) shows.
    #[default]
    Android,
    /// The window's pixels, (0, 0) the top left of the app's frame: what a picture of
    /// [`ScreenshotSize::Window`](crate::screenshot::ScreenshotSize::Window) shows.
    Window,
}

/// How a task shows in its window: its size in the guest's pixels and the scale its window shows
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

/// What an app is asked to take, in the coordinates of a [`Space`].
#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    /// A finger down at a point and up after `hold_ms`.
    Touch { at: (f32, f32), hold_ms: u32 },
    /// A mouse button pressed at a point and released after `hold_ms`: the secondary one is a
    /// right click.
    Click {
        at: (f32, f32),
        button: MouseButton,
        hold_ms: u32,
    },
    /// Fingers, each along its own path, all down together and up together after
    /// `duration_ms`. One is a drag or a swipe, two moving apart or together are a pinch.
    Drag {
        paths: Vec<Vec<(f32, f32)>>,
        duration_ms: u32,
    },
    /// The mouse moved over the app to a point, no button held.
    Move { to: (f32, f32) },
    /// The wheel turned with the mouse at a point, in notches: positive `dy` scrolls up,
    /// positive `dx` right.
    Scroll { at: (f32, f32), dx: f32, dy: f32 },
}

/// One event of a gesture, `at_ms` after the gesture began.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub at_ms: u32,
    pub event: PointerEvent,
}

impl Gesture {
    /// Checks the gesture against the limits and `view`, before anything of it is sent.
    pub fn check(&self, space: Space, view: &View) -> Result<(), String> {
        let on = |point: (f32, f32)| {
            if view.contains(space, point) {
                return Ok(());
            }
            let ((width, height), pixels) = match space {
                Space::Android => ((view.width, view.height), "Android pixels"),
                Space::Window => (view.window_size(), "window pixels"),
            };
            Err(format!(
                "({}, {}) is outside the app, which is {width}x{height} {pixels}",
                point.0, point.1
            ))
        };
        let time = |ms: u32| {
            if ms > MAX_GESTURE_MS {
                Err(format!("it takes at most {MAX_GESTURE_MS} ms, not {ms}"))
            } else {
                Ok(())
            }
        };
        match self {
            Gesture::Touch { at, hold_ms } | Gesture::Click { at, hold_ms, .. } => {
                on(*at)?;
                time(*hold_ms)
            }
            Gesture::Drag { paths, duration_ms } => {
                if paths.is_empty() || paths.len() > MAX_FINGERS {
                    return Err(format!(
                        "a drag has 1 to {MAX_FINGERS} fingers, not {}",
                        paths.len()
                    ));
                }
                for path in paths {
                    if path.is_empty() || path.len() > MAX_PATH_POINTS {
                        return Err(format!(
                            "a path has 1 to {MAX_PATH_POINTS} points, not {}",
                            path.len()
                        ));
                    }
                    path.iter().try_for_each(|point| on(*point))?;
                }
                time(*duration_ms)
            }
            Gesture::Move { to } => on(*to),
            Gesture::Scroll { at, dx, dy } => {
                if !dx.is_finite() || !dy.is_finite() {
                    return Err("the wheel turns by a number of notches".into());
                }
                on(*at)
            }
        }
    }

    /// The events of the gesture for task `task_id`, in the order and at the times the guest
    /// takes them, positions in the guest's pixels.
    pub fn steps(&self, task_id: i32, space: Space, view: &View) -> Vec<Step> {
        let android = |point: (f32, f32)| view.to_android(space, point);
        let mouse = |at_ms, action, at| Step {
            at_ms,
            event: PointerEvent::new(task_id, action, PointerTool::Mouse, android(at)),
        };
        match self {
            Gesture::Touch { at, hold_ms } => fingers(task_id, &[vec![android(*at)]], *hold_ms),
            Gesture::Drag { paths, duration_ms } => {
                let paths: Vec<Vec<_>> = paths
                    .iter()
                    .map(|path| path.iter().map(|p| android(*p)).collect())
                    .collect();
                fingers(task_id, &paths, *duration_ms)
            }
            Gesture::Click {
                at,
                button,
                hold_ms,
            } => {
                let mut down = mouse(0, PointerAction::Down, *at);
                down.event.buttons = button.bits();
                down.event.pressure = 1.0;
                vec![down, mouse(*hold_ms, PointerAction::Up, *at)]
            }
            Gesture::Move { to } => vec![mouse(0, PointerAction::HoverMove, *to)],
            Gesture::Scroll { at, dx, dy } => {
                let mut wheel = mouse(0, PointerAction::Scroll, *at);
                wheel.event.scroll_x = *dx;
                wheel.event.scroll_y = *dy;
                vec![mouse(0, PointerAction::HoverMove, *at), wheel]
            }
        }
    }
}

/// The touch events of fingers that go down together at the first point of their paths, move
/// along them over `duration_ms` and lift together at the last points.
fn fingers(task_id: i32, paths: &[Vec<(f32, f32)>], duration_ms: u32) -> Vec<Step> {
    let mut out = Vec::new();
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
            event: touch(id, PointerAction::Down, path[0]),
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
                    event: touch(id, PointerAction::Move, along(path, progress)),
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
            event: touch(id, PointerAction::Up, *path.last().unwrap_or(&path[0])),
        });
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View::new(1000, 2000, (1, 2))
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
    fn fr45_a_touch_is_a_finger_down_and_up_at_the_point() {
        let touch = Gesture::Touch {
            at: (100.0, 50.0),
            hold_ms: 800,
        };
        let steps = touch.steps(7, Space::Window, &view());
        assert_eq!(steps.len(), 2);
        let down = &steps[0].event;
        assert_eq!(down.action, PointerAction::Down);
        assert_eq!(down.tool, PointerTool::Touch);
        assert_eq!((down.x, down.y, down.task_id), (200.0, 100.0, 7));
        assert_eq!(steps[1].at_ms, 800);
        assert_eq!(steps[1].event.action, PointerAction::Up);
    }

    #[test]
    fn fr45_a_drag_moves_along_its_path_in_its_time() {
        let drag = Gesture::Drag {
            paths: vec![vec![(0.0, 0.0), (100.0, 0.0)]],
            duration_ms: 80,
        };
        let steps = drag.steps(1, Space::Android, &view());
        let last_move = &steps[steps.len() - 2].event;
        assert_eq!(last_move.action, PointerAction::Move);
        assert_eq!((last_move.x, last_move.y), (100.0, 0.0));
        assert!(steps.windows(2).all(|w| w[0].at_ms <= w[1].at_ms));
        assert_eq!(steps.last().unwrap().at_ms, 80);
    }

    #[test]
    fn fr45_a_pinch_puts_two_fingers_down_with_their_own_ids() {
        let pinch = Gesture::Drag {
            paths: vec![
                vec![(400.0, 1000.0), (100.0, 1000.0)],
                vec![(600.0, 1000.0), (900.0, 1000.0)],
            ],
            duration_ms: 100,
        };
        let downs: Vec<u32> = pinch
            .steps(1, Space::Android, &view())
            .iter()
            .filter(|step| step.event.action == PointerAction::Down)
            .map(|step| step.event.pointer_id)
            .collect();
        assert_eq!(downs, [0, 1]);
    }

    #[test]
    fn fr45_a_right_click_holds_the_secondary_button() {
        let click = Gesture::Click {
            at: (1.0, 1.0),
            button: MouseButton::Secondary,
            hold_ms: PRESS_MS,
        };
        let steps = click.steps(1, Space::Android, &view());
        assert_eq!(steps[0].event.tool, PointerTool::Mouse);
        assert_eq!(steps[0].event.buttons, buttons::SECONDARY);
        assert_eq!(steps[1].event.buttons, 0);
    }

    #[test]
    fn fr45_the_wheel_and_the_mouse_move_without_pressing() {
        let scroll = Gesture::Scroll {
            at: (1.0, 1.0),
            dx: 0.0,
            dy: -2.0,
        };
        let steps = scroll.steps(1, Space::Android, &view());
        assert_eq!(steps[1].event.action, PointerAction::Scroll);
        assert_eq!(steps[1].event.scroll_y, -2.0);
        let moved = Gesture::Move { to: (3.0, 4.0) }.steps(1, Space::Android, &view());
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].event.action, PointerAction::HoverMove);
    }

    #[test]
    fn fr45_a_gesture_off_the_app_or_too_long_is_refused() {
        let touch = |x: f32, hold_ms: u32| Gesture::Touch {
            at: (x, 1.0),
            hold_ms,
        };
        let check = |gesture: Gesture| gesture.check(Space::Android, &view());
        assert!(check(touch(1000.0, 0)).is_err());
        assert!(check(touch(1.0, MAX_GESTURE_MS + 1)).is_err());
        assert!(check(touch(1.0, 0)).is_ok());
        let paths = vec![vec![(1.0, 1.0)]; MAX_FINGERS + 1];
        let drag = Gesture::Drag {
            paths,
            duration_ms: 10,
        };
        assert!(check(drag).is_err());
    }
}
