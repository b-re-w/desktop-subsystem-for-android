//! `dsa tree`, `dsa screenshot`, `dsa tap`, `dsa drag`, `dsa move`, `dsa scroll` and `dsa text`:
//! what one app shows, and input to it, through the service. The input goes to the app's task
//! alone: the user's own pointer and keyboard are not moved, and the window does not have to be
//! in front. `dsa mcp` ([`crate::mcp`]) gives a program the same.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use dsa_host_core::accessibility::{ActionRequest, GuestAccessibility, NodeAction, Tree};
use dsa_host_core::host_api::{AccessibilityStream, ClientError, HostApiClient, InputStream};
use dsa_host_core::ime::ImeEvent;
use dsa_host_core::tasks::Task;
use dsx_window::gestures::{Gesture, MouseButton, Space, Step, View, DRAG_MS, PRESS_MS};
use dsx_window::screenshot::ScreenshotSize;
use serde_json::{json, Value};

use super::{Command, Connect, Invocation};

const TREE_USAGE: &str = "usage: dsa tree <package> [<action> <node> [<value>]], where the node \
     is an ID the tree names and the action is one it lists for it: click, long-click, focus, \
     accessibility-focus, select, expand, collapse, show, scroll-forward, scroll-backward, \
     set-text <text>, set-progress <number>, set-selection <start> <end> or \
     scroll-to-position <row> <column>";
const SCREENSHOT_USAGE: &str = "usage: dsa screenshot <package> -o <file.png> [--window-size]";
const TAP_USAGE: &str = "usage: dsa tap <package> <x> <y> [--touch | --button \
     primary|secondary|middle] [--hold <ms>] [--window]";
const DRAG_USAGE: &str = "usage: dsa drag <package> <path>... [--ms <ms>] [--window], where each \
     finger's path is its points, such as \"100,200;100,600\"";
const MOVE_USAGE: &str = "usage: dsa move <package> <x> <y> [--window]";
const SCROLL_USAGE: &str = "usage: dsa scroll <package> <x> <y> <dx> <dy> [--window], in the \
     wheel's notches: up and right are positive";
const TEXT_USAGE: &str = "usage: dsa text <package> <text>";
const MCP_USAGE: &str = "usage: dsa mcp --app <package> [--app <package>]...";

/// How long a tree, or the answer to an action on it, is waited for.
const TREE_WAIT: Duration = Duration::from_secs(10);

/// What `dsa tree`, `dsa screenshot`, `dsa drag`, `dsa move`, `dsa scroll`, `dsa text` and
/// `dsa mcp` are asked.
#[derive(Debug, Clone, PartialEq)]
pub enum AppScreen {
    /// Print the app's accessibility tree.
    Tree { package: String },
    /// Do an action on a node of the tree, named by the ID the tree gives it.
    Act {
        package: String,
        node: String,
        action: String,
        /// What the action takes, as [`action_request`] reads it.
        value: String,
    },
    Screenshot {
        package: String,
        output: PathBuf,
        size: ScreenshotSize,
    },
    /// Give the app pointer input.
    Point {
        package: String,
        space: Space,
        gesture: Gesture,
    },
    /// Type text into the app's focused field.
    Text { package: String, text: String },
    /// Serve the apps named to a program that speaks MCP.
    Mcp { apps: Vec<String> },
}

/// How `dsa tap` presses, beyond where: the mouse's primary button and a quick click unless the
/// options say otherwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TapOptions {
    pub touch: bool,
    pub button: Option<MouseButton>,
    pub hold_ms: Option<u32>,
    pub space: Space,
}

impl TapOptions {
    /// The press at `at`.
    pub fn gesture(&self, at: (f32, f32)) -> Result<Gesture, String> {
        let hold_ms = self.hold_ms.unwrap_or(PRESS_MS);
        match (self.touch, self.button) {
            (true, Some(_)) => Err(format!("a finger has no button\n{TAP_USAGE}")),
            (true, None) => Ok(Gesture::Touch { at, hold_ms }),
            (false, button) => Ok(Gesture::Click {
                at,
                button: button.unwrap_or(MouseButton::Primary),
                hold_ms,
            }),
        }
    }
}

/// The mouse button `word` names.
pub fn mouse_button(word: &str) -> Result<MouseButton, String> {
    match word {
        "primary" | "left" => Ok(MouseButton::Primary),
        "secondary" | "right" => Ok(MouseButton::Secondary),
        "middle" => Ok(MouseButton::Tertiary),
        _ => Err(format!("{word:?} is not a mouse button\n{TAP_USAGE}")),
    }
}

/// The milliseconds `option` is given.
pub fn milliseconds(option: &str, value: Option<&str>) -> Result<u32, String> {
    value
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| format!("{option} needs a whole number of milliseconds, such as 500"))
}

fn number(word: &str) -> Result<f32, String> {
    word.parse()
        .ok()
        .filter(|number: &f32| number.is_finite())
        .ok_or_else(|| format!("{word:?} is not a number"))
}

/// A finger's path, written as "x,y;x,y;...".
fn path(word: &str) -> Result<Vec<(f32, f32)>, String> {
    word.split(';')
        .map(|pair| {
            let (x, y) = pair
                .split_once(',')
                .ok_or_else(|| format!("{pair:?} is not a point, such as 100,200"))?;
            Ok((number(x)?, number(y)?))
        })
        .collect()
}

/// Reads the `words` after the name of `command`.
pub fn parse(command: Command, words: &[String]) -> Result<AppScreen, String> {
    let usage = match command {
        Command::Tree => TREE_USAGE,
        Command::Screenshot => SCREENSHOT_USAGE,
        Command::Drag => DRAG_USAGE,
        Command::Move => MOVE_USAGE,
        Command::Scroll => SCROLL_USAGE,
        Command::Text => TEXT_USAGE,
        _ => MCP_USAGE,
    };
    let mut plain: Vec<&str> = Vec::new();
    let mut apps: Vec<String> = Vec::new();
    let mut output = None;
    let mut size = ScreenshotSize::Android;
    let mut space = Space::Android;
    let mut duration_ms = DRAG_MS;
    let mut words = words.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            // Everything after it is a word, however it begins.
            "--" => plain.extend(words.by_ref()),
            "-o" | "--output" if command == Command::Screenshot => {
                output = Some(PathBuf::from(words.next().ok_or(usage)?));
            }
            "--window-size" if command == Command::Screenshot => size = ScreenshotSize::Window,
            "--window" if matches!(command, Command::Drag | Command::Move | Command::Scroll) => {
                space = Space::Window;
            }
            "--ms" if command == Command::Drag => {
                duration_ms = milliseconds("--ms", words.next())?;
            }
            "--app" if command == Command::Mcp => {
                let app = package(words.next().ok_or(usage)?, usage)?;
                if !apps.contains(&app) {
                    apps.push(app);
                }
            }
            option if option.starts_with("--") => {
                return Err(format!("unexpected {option:?}\n{usage}"));
            }
            word => plain.push(word),
        }
    }
    if command == Command::Mcp {
        return match plain.first() {
            Some(word) => Err(format!("unexpected {word:?}\n{usage}")),
            None => Ok(AppScreen::Mcp { apps }),
        };
    }
    let Some((name, rest)) = plain.split_first() else {
        return Err(usage.to_string());
    };
    let package = package(name, usage)?;
    let point = |package, gesture| AppScreen::Point {
        package,
        space,
        gesture,
    };
    match (command, rest) {
        (Command::Tree, []) => Ok(AppScreen::Tree { package }),
        (Command::Tree, [action, node, value @ ..]) => {
            let value = value.join(" ");
            action_request(action, &value).map_err(|why| format!("{why}\n{usage}"))?;
            Ok(AppScreen::Act {
                package,
                node: node.to_string(),
                action: action.to_string(),
                value,
            })
        }
        (Command::Screenshot, []) => Ok(AppScreen::Screenshot {
            package,
            output: output.ok_or(usage)?,
            size,
        }),
        (Command::Drag, [_, ..]) => Ok(point(
            package,
            Gesture::Drag {
                paths: rest
                    .iter()
                    .map(|word| path(word))
                    .collect::<Result<_, _>>()?,
                duration_ms,
            },
        )),
        (Command::Move, [x, y]) => Ok(point(
            package,
            Gesture::Move {
                to: (number(x)?, number(y)?),
            },
        )),
        (Command::Scroll, [x, y, dx, dy]) => Ok(point(
            package,
            Gesture::Scroll {
                at: (number(x)?, number(y)?),
                dx: number(dx)?,
                dy: number(dy)?,
            },
        )),
        (Command::Text, [_, ..]) => Ok(AppScreen::Text {
            package,
            text: rest.join(" "),
        }),
        _ => Err(usage.to_string()),
    }
}

fn package(name: &str, usage: &str) -> Result<String, String> {
    if super::is_package_name(name) {
        Ok(name.to_string())
    } else {
        Err(format!(
            "{name:?} is not a package name, such as com.android.settings\n{usage}"
        ))
    }
}

/// Every action the tree may list for a node.
pub const NODE_ACTIONS: [NodeAction; 14] = [
    NodeAction::Click,
    NodeAction::LongClick,
    NodeAction::SetText,
    NodeAction::ScrollForward,
    NodeAction::ScrollBackward,
    NodeAction::Focus,
    NodeAction::AccessibilityFocus,
    NodeAction::Select,
    NodeAction::SetSelection,
    NodeAction::Expand,
    NodeAction::Collapse,
    NodeAction::SetProgress,
    NodeAction::ShowOnScreen,
    NodeAction::ScrollToPosition,
];

/// The action `word` names with the `value` it takes: the text of set-text, the number of
/// set-progress, the start and end of set-selection in UTF-16 units, the row and column of
/// scroll-to-position. The others take none.
fn action_request(word: &str, value: &str) -> Result<ActionRequest, String> {
    fn pair<T: std::str::FromStr>(value: &str) -> Option<(T, T)> {
        let mut words = value.split_whitespace().map(|word| word.parse().ok());
        match (words.next(), words.next(), words.next()) {
            (Some(Some(one)), Some(Some(other)), None) => Some((one, other)),
            _ => None,
        }
    }
    let action = NODE_ACTIONS
        .into_iter()
        .find(|action| action_word(*action) == word)
        .ok_or_else(|| format!("{word:?} is not an action"))?;
    let mut request = ActionRequest {
        action,
        ..ActionRequest::default()
    };
    match action {
        NodeAction::SetText => request.text = value.to_string(),
        NodeAction::SetProgress => request.progress = number(value)?,
        NodeAction::SetSelection => {
            request.selection = pair(value).ok_or("set-selection needs a start and an end")?;
        }
        NodeAction::ScrollToPosition => {
            request.position = pair(value).ok_or("scroll-to-position needs a row and a column")?;
        }
        _ if !value.is_empty() => return Err(format!("{word} takes no value")),
        _ => {}
    }
    Ok(request)
}

pub fn action_word(action: NodeAction) -> &'static str {
    match action {
        NodeAction::Click => "click",
        NodeAction::LongClick => "long-click",
        NodeAction::SetText => "set-text",
        NodeAction::ScrollForward => "scroll-forward",
        NodeAction::ScrollBackward => "scroll-backward",
        NodeAction::Focus => "focus",
        NodeAction::AccessibilityFocus => "accessibility-focus",
        NodeAction::Select => "select",
        NodeAction::SetSelection => "set-selection",
        NodeAction::Expand => "expand",
        NodeAction::Collapse => "collapse",
        NodeAction::SetProgress => "set-progress",
        NodeAction::ShowOnScreen => "show",
        NodeAction::ScrollToPosition => "scroll-to-position",
    }
}

/// The task of `package` that a command reads or gives input to: the one `dsa key` presses in
/// too, its focused task, else its newest.
pub fn app_task(client: &mut HostApiClient, package: &str) -> Result<Task, String> {
    let list = client.tasks().map_err(|e| e.to_string())?;
    super::tap_task(&list, package)
        .cloned()
        .ok_or_else(|| format!("{package} has no task in Android; dsa launch {package} opens one"))
}

/// Checks `gesture` against `task` and gives its events. Asking for the window's scale also has
/// Android ready for the input when it rested ([`window_scale`]); a gesture in Android's pixels
/// needs no window to show the task.
pub fn steps(
    client: &mut HostApiClient,
    task: &Task,
    space: Space,
    gesture: &Gesture,
) -> Result<Vec<Step>, String> {
    let scale = match space {
        Space::Android => window_scale(client, task.task_id)?.unwrap_or(1.0),
        Space::Window => {
            client
                .take_screenshot(task.task_id, ScreenshotSize::Android, true)
                .map_err(|e| e.to_string())?
                .scale
        }
    };
    let view = View {
        width: task.bounds.width(),
        height: task.bounds.height(),
        scale,
    };
    // A task whose size the guest has not said yet has no edge to check against.
    if view.width > 0 && view.height > 0 {
        gesture
            .check(space, &view)
            .map_err(|why| format!("task {} of {}: {why}", task.task_id, task.package_name))?;
    }
    Ok(gesture.steps(task.task_id, space, &view))
}

/// Sends `steps`, each at its time from the first. The connection is the gesture's own end too:
/// one that breaks lifts what it left down.
pub fn send_steps(stream: &mut InputStream, steps: &[Step]) -> Result<(), ClientError> {
    let start = Instant::now();
    for step in steps {
        let at = start + Duration::from_millis(u64::from(step.at_ms));
        thread::sleep(at.saturating_duration_since(Instant::now()));
        stream.send(&step.event)?;
    }
    Ok(())
}

/// Types `text` into the focused field of task `task_id`, in as many events as it takes.
pub fn send_text(stream: &mut InputStream, task_id: i32, text: &str) -> Result<(), ClientError> {
    let mut rest = text;
    while !rest.is_empty() {
        let part = dsa_host_core::ime::bounded(rest);
        rest = &rest[part.len()..];
        stream.send_ime(&ImeEvent::Commit {
            task_id,
            text: part,
        })?;
    }
    Ok(())
}

/// The scale the window of task `task_id` shows it at; `None` when the service has none to
/// give, as when no window shows the task. The service wakes a guest that rests, as it does
/// while every window is minimized, before it answers, and the task can then be read and takes
/// input: whatever uses a task asks this first.
pub fn window_scale(client: &mut HostApiClient, task_id: i32) -> Result<Option<f32>, String> {
    match client.take_screenshot(task_id, ScreenshotSize::Android, true) {
        Ok(answer) => Ok(Some(answer.scale)),
        Err(ClientError::Service { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// `tree`, the accessibility tree of `task`, whose window shows it at `scale`: its nodes in
/// order, each with the ID it keeps while it and its window live, what it is, what it says,
/// where it is in the guest's pixels and in the window's (null when no window shows the task),
/// and what can be done to it.
pub fn tree_json(task: &Task, scale: Option<f32>, tree: &Tree) -> Value {
    let mut nodes = Vec::new();
    let mut stack: Vec<(u32, u32)> = tree.roots().iter().rev().map(|id| (*id, 0)).collect();
    while let Some((id, depth)) = stack.pop() {
        let Some(node) = tree.node(id) else { continue };
        let b = node.bounds;
        nodes.push(json!({
            "id": node.stable_id,
            "depth": depth,
            "class": node.class_name,
            "name": tree.name(id),
            "text": if node.states.password { String::new() } else { node.text.clone() },
            "content_desc": node.description,
            "hint": node.hint,
            "state": node.state_description,
            "view_id": node.view_id,
            "bounds": [b.left, b.top, b.right, b.bottom],
            "window_bounds": scale.map(|scale| {
                [b.left, b.top, b.right, b.bottom].map(|edge| (edge as f32 * scale).round())
            }),
            "enabled": node.states.enabled,
            "checkable": node.states.checkable,
            "checked": node.states.checked,
            "selected": node.states.selected,
            "scrollable": node.states.scrollable,
            "password": node.states.password,
            "editable": node.states.editable,
            "focused": tree.focused() == Some(id),
            "range": node.range.map(|range| [range.min, range.max, range.current]),
            "selection": node.selection.map(|(start, end)| [start, end]),
            "actions": node.actions.iter().map(|a| action_word(*a)).collect::<Vec<_>>(),
        }));
        for child in node.children.iter().rev() {
            stack.push((*child, depth + 1));
        }
    }
    json!({
        "task_id": task.task_id,
        "package": task.package_name,
        "android_width": task.bounds.width(),
        "android_height": task.bounds.height(),
        "scale": scale,
        "nodes": nodes,
    })
}

fn describe_tree(tree: &Value) -> String {
    let mut out = format!(
        "Task {} of {}: {}x{} Android pixels",
        tree["task_id"],
        tree["package"].as_str().unwrap_or_default(),
        tree["android_width"],
        tree["android_height"],
    );
    if let Some(scale) = tree["scale"].as_f64() {
        out.push_str(&format!(", shown at {scale}x"));
    }
    out.push('\n');
    for node in tree["nodes"].as_array().into_iter().flatten() {
        let depth = node["depth"].as_u64().unwrap_or(0) as usize;
        let bounds = &node["bounds"];
        let actions: Vec<&str> = node["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        out.push_str(&format!(
            "{}{} {} {:?} [{},{} {},{}]{}\n",
            "  ".repeat(depth),
            node["id"].as_str().unwrap_or_default(),
            node["class"]
                .as_str()
                .unwrap_or_default()
                .rsplit('.')
                .next()
                .unwrap_or_default(),
            node["name"].as_str().unwrap_or_default(),
            bounds[0],
            bounds[1],
            bounds[2],
            bounds[3],
            if actions.is_empty() {
                String::new()
            } else {
                format!(" ({})", actions.join(", "))
            }
        ));
    }
    out.trim_end().to_string()
}

/// A watch of a task's accessibility tree. The IDs that name its nodes do not depend on it: they
/// are the guest's own, and another watch finds the same nodes by them.
pub struct TreeWatch {
    stream: AccessibilityStream,
    pub tree: Tree,
}

impl TreeWatch {
    /// Begins watching the tree of task `task_id` and waits for the whole of it. An app that is
    /// still opening has no window to read, which comes as a tree without nodes: the wait goes
    /// on until it has one.
    pub fn open(client: HostApiClient, task_id: i32) -> Result<TreeWatch, String> {
        let mut watch = TreeWatch {
            stream: client
                .watch_accessibility(task_id)
                .map_err(|e| e.to_string())?,
            tree: Tree::new(),
        };
        let deadline = Instant::now() + TREE_WAIT;
        while watch.tree.roots().is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(match watch.tree.epoch() {
                    Some(_) => "the app shows no window that can be read".into(),
                    None => "the app sent no accessibility tree in time".into(),
                });
            }
            watch.next(left)?;
        }
        Ok(watch)
    }

    /// Takes the next message of the watch, waiting at most `timeout`. `None` when none came.
    fn next(&mut self, timeout: Duration) -> Result<Option<GuestAccessibility>, String> {
        let message = self
            .stream
            .next(timeout)
            .map_err(|error| format!("the watch of the app's tree ended: {error}"))?;
        if let Some(GuestAccessibility::Tree(update)) = &message {
            self.tree
                .apply(update.clone())
                .map_err(|why| format!("the app's tree did not add up: {why:?}"))?;
        }
        Ok(message)
    }

    /// Takes every change that has already come, without waiting for more. An error when the
    /// watch has ended.
    pub fn catch_up(&mut self) -> Result<(), String> {
        while self.next(Duration::ZERO)?.is_some() {}
        Ok(())
    }

    /// Does the action `action` names, with the `value` it takes, on the node whose ID is `node`
    /// and waits for the app's answer.
    pub fn act(&mut self, node: &str, action: &str, value: &str) -> Result<(), String> {
        let request = action_request(action, value)?;
        let node_id = self.tree.by_stable_id(node).ok_or_else(|| {
            format!("the app shows no node {node} now; read the tree again for what it shows")
        })?;
        // The answer goes to every watch of the task, a screen reader's too, so the number is one
        // no other watch counts to.
        let request_id = RandomState::new().build_hasher().finish() as u32;
        self.stream
            .perform(&ActionRequest {
                epoch: self.tree.epoch().unwrap_or_default(),
                node_id,
                request_id,
                ..request
            })
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + TREE_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the app did not answer the action in time".into());
            }
            if let Some(GuestAccessibility::ActionResult(result)) = self.next(left)? {
                if result.request_id == request_id {
                    return result.outcome;
                }
            }
        }
    }
}

/// Runs the command of `invocation` against the service `connect` reaches.
pub fn run(invocation: &Invocation, connect: &mut Connect<'_>) -> Result<String, String> {
    let json = invocation.json;
    let screen = invocation
        .app_screen
        .as_ref()
        .ok_or("the command says nothing to do")?;
    if let AppScreen::Mcp { apps } = screen {
        return crate::mcp::serve(apps, connect);
    }
    let mut client = connect()?;
    match screen {
        AppScreen::Tree { package } => {
            let task = app_task(&mut client, package)?;
            let scale = window_scale(&mut client, task.task_id)?;
            let watch = TreeWatch::open(client, task.task_id)?;
            let tree = tree_json(&task, scale, &watch.tree);
            Ok(if json {
                tree.to_string()
            } else {
                describe_tree(&tree)
            })
        }
        AppScreen::Act {
            package,
            node,
            action,
            value,
        } => {
            let task = app_task(&mut client, package)?;
            window_scale(&mut client, task.task_id)?;
            TreeWatch::open(client, task.task_id)?.act(node, action, value)?;
            Ok(if json {
                json!({ "task_id": task.task_id, "node": node, "action": action }).to_string()
            } else {
                format!(
                    "Did {action} on node {node} in task {} of {package}",
                    task.task_id
                )
            })
        }
        AppScreen::Screenshot {
            package,
            output,
            size,
        } => {
            let task = app_task(&mut client, package)?;
            let shot = client
                .take_screenshot(task.task_id, *size, false)
                .map_err(|e| e.to_string())?;
            std::fs::write(output, &shot.png)
                .map_err(|e| format!("could not save {}: {e}", output.display()))?;
            Ok(if json {
                json!({
                    "task_id": task.task_id,
                    "file": output.display().to_string(),
                    "width": shot.width,
                    "height": shot.height,
                    "android_width": shot.android_width,
                    "android_height": shot.android_height,
                    "scale": shot.scale,
                    "secure": shot.secure,
                })
                .to_string()
            } else {
                format!(
                    "Saved a {}x{} picture of task {} of {package} as {}{}",
                    shot.width,
                    shot.height,
                    task.task_id,
                    output.display(),
                    if shot.secure {
                        " (black: the app shows a secure screen)"
                    } else {
                        ""
                    }
                )
            })
        }
        AppScreen::Point {
            package,
            space,
            gesture,
        } => {
            let task = app_task(&mut client, package)?;
            let steps = steps(&mut client, &task, *space, gesture)?;
            let mut stream = client.stream_input().map_err(|e| e.to_string())?;
            send_steps(&mut stream, &steps).map_err(|e| e.to_string())?;
            Ok(if json {
                json!({ "task_id": task.task_id }).to_string()
            } else {
                let did = match gesture {
                    Gesture::Drag { .. } => "Dragged in",
                    Gesture::Move { .. } => "Moved the mouse over",
                    Gesture::Scroll { .. } => "Turned the wheel over",
                    Gesture::Touch { .. } | Gesture::Click { .. } => "Tapped",
                };
                format!("{did} task {} of {package}", task.task_id)
            })
        }
        AppScreen::Text { package, text } => {
            let task = app_task(&mut client, package)?;
            window_scale(&mut client, task.task_id)?;
            let mut stream = client.stream_input().map_err(|e| e.to_string())?;
            send_text(&mut stream, task.task_id, text).map_err(|e| e.to_string())?;
            Ok(if json {
                json!({ "task_id": task.task_id }).to_string()
            } else {
                format!("Typed into task {} of {package}", task.task_id)
            })
        }
        AppScreen::Mcp { .. } => unreachable!("served before connecting"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::accessibility::TreeUpdate;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn fr45_a_drag_has_a_path_for_each_finger() {
        let drag = parse(
            Command::Drag,
            &words("com.example 400,10;100,10 600,10;900,10 --ms 500 --window"),
        );
        assert_eq!(
            drag,
            Ok(AppScreen::Point {
                package: "com.example".into(),
                space: Space::Window,
                gesture: Gesture::Drag {
                    paths: vec![
                        vec![(400.0, 10.0), (100.0, 10.0)],
                        vec![(600.0, 10.0), (900.0, 10.0)],
                    ],
                    duration_ms: 500,
                },
            })
        );
        for wrong in ["com.example", "com.example 1", "com.example 1,x", ""] {
            assert!(parse(Command::Drag, &words(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn fr45_the_other_commands_read_their_words() {
        let scroll = parse(Command::Scroll, &words("com.example 1 2 0 -3")).unwrap();
        assert!(matches!(
            scroll,
            AppScreen::Point {
                gesture: Gesture::Scroll { dy, .. },
                ..
            } if dy == -3.0
        ));
        assert_eq!(
            parse(Command::Text, &words("com.example -- --help me")),
            Ok(AppScreen::Text {
                package: "com.example".into(),
                text: "--help me".into(),
            })
        );
        assert_eq!(
            parse(Command::Tree, &words("com.example set-text 1f-b two words")),
            Ok(AppScreen::Act {
                package: "com.example".into(),
                node: "1f-b".into(),
                action: "set-text".into(),
                value: "two words".into(),
            })
        );
        assert!(parse(Command::Tree, &words("com.example jump 1f-b")).is_err());
        assert!(parse(Command::Screenshot, &words("com.example")).is_err());
        assert!(parse(Command::Move, &words("com.example 1 2 3")).is_err());
        assert_eq!(
            parse(Command::Mcp, &words("--app com.a --app com.b --app com.a")),
            Ok(AppScreen::Mcp {
                apps: words("com.a com.b"),
            })
        );
        assert_eq!(
            parse(Command::Mcp, &[]),
            Ok(AppScreen::Mcp { apps: vec![] })
        );
    }

    #[test]
    fn fr45_every_action_the_tree_lists_can_be_done() {
        for action in NODE_ACTIONS {
            let value = match action {
                NodeAction::SetText => "two words",
                NodeAction::SetProgress => "0.5",
                NodeAction::SetSelection | NodeAction::ScrollToPosition => "3 5",
                _ => "",
            };
            let request = action_request(action_word(action), value).unwrap();
            assert_eq!(request.action, action);
        }
        let read = |word, value| action_request(word, value).unwrap();
        assert_eq!(read("set-progress", "0.5").progress, 0.5);
        assert_eq!(read("set-selection", "3 5").selection, (3, 5));
        assert_eq!(read("scroll-to-position", "3 5").position, (3, 5));
        for (word, value) in [
            ("set-progress", "loud"),
            ("set-selection", "3"),
            ("scroll-to-position", "1 2 3"),
            ("click", "twice"),
            ("jump", ""),
        ] {
            assert!(action_request(word, value).is_err(), "{word} {value}");
        }
    }

    fn tree(epoch: u32, first: u32) -> Tree {
        let node = |id: u32, stable: &str, description: &str, children: Vec<u32>| {
            dsx_window::accessibility::Node {
                id,
                stable_id: stable.into(),
                description: description.into(),
                children,
                actions: vec![NodeAction::Click],
                ..Default::default()
            }
        };
        let mut tree = Tree::new();
        tree.apply(TreeUpdate {
            task_id: 3,
            epoch,
            full: true,
            roots: vec![first],
            nodes: vec![
                node(first, "1f-a", "", vec![first + 1]),
                node(first + 1, "1f-b", "Send", Vec::new()),
            ],
            ..Default::default()
        })
        .unwrap();
        tree
    }

    #[test]
    fn fr45_a_node_is_named_by_the_id_it_keeps_in_every_watch() {
        let task = Task::default();
        // Two commands, two watches: the numbers the watches use differ, the IDs do not.
        let (one, other) = (tree(1, 1), tree(9, 40));
        assert_eq!(one.by_stable_id("1f-b"), Some(2));
        assert_eq!(other.by_stable_id("1f-b"), Some(41));
        assert_eq!(other.by_stable_id("1f-c"), None);
        assert_eq!(other.by_stable_id(""), None);
        let (one, other) = (
            tree_json(&task, Some(2.0), &one),
            tree_json(&task, Some(2.0), &other),
        );
        assert_eq!(one, other);
        assert_eq!(one["nodes"][1]["id"], "1f-b");
        assert_eq!(one["nodes"][1]["content_desc"], "Send");
        // Without a window the node's place in it is not known.
        let hidden = tree_json(&task, None, &tree(1, 1));
        assert!(hidden["nodes"][0]["window_bounds"].is_null());
    }
}
