//! `dsa agent`: an AI agent uses one Android app the owner allowed, through the service: its
//! accessibility tree, a picture of its window, and input that goes to the app alone. The
//! owner's pointer and keyboard are never moved, and the window does not have to be in front,
//! or even shown.
//!
//! `dsa agent mcp` serves the same as a Model Context Protocol server on standard input and
//! output, for an agent that speaks it.

use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

use dsa_host_core::host_api::{ClientError, HostApiClient};
use dsa_protocol::host_api::types::{
    self, agent_input, envelope::Body, request, response, Envelope,
};
use dsa_protocol::host_api::{decode, send};
use dsa_transport::{Connector, TransportError};
use dsx_window::accessibility::{ActionRequest, NodeAction, Tree, TreeUpdate};
use serde_json::{json, Value};

/// How `dsa agent` is used.
pub const AGENT_USAGE: &str = "usage: dsa agent <command> [--json]\n\
  apps that agents may use, and what they did:\n\
    access | log | allow <package> | deny <package> | stop | resume\n\
  reading an app (add --task <id> for one of its windows):\n\
    tree <package> | shot <package> [-o <file.png>] [--window-size]\n\
    apps | launch <package>\n\
    act <package> <node> <click|long-click|focus|scroll-forward|scroll-backward|expand|collapse|\n\
        select|show|set-text <text>>\n\
  input to an app, in Android pixels (add --window for window pixels):\n\
    tap <package> <x> <y> | long-press <package> <x> <y> [--hold <ms>]\n\
    drag <package> <x1> <y1> <x2> <y2> [--ms <ms>] | swipe <package> <x1> <y1> <x2> <y2>\n\
    fingers <package> <x,y;x,y;...> <x,y;...> ... [--ms <ms>]\n\
    pinch <package> <cx> <cy> <from> <to> [--ms <ms>]\n\
    move <package> <x> <y> | click <package> <x> <y> | right-click <package> <x> <y>\n\
    wheel <package> <x> <y> <dx> <dy> | key <package> <key>... | text <package> <text>\n\
  mcp: the same as a Model Context Protocol server on standard input and output";

/// How long a tree is waited for once the watch began.
const TREE_WAIT: Duration = Duration::from_secs(10);
/// How long the owner has to confirm that agents may use an app, as the service gives the same
/// check for root requests.
const OWNER_WAIT: Duration = dsa_host_core::root_elevation::ANSWER_TIMEOUT;
/// How long a gesture may take, beyond its own length, before the answer is given up.
const INPUT_SLACK: Duration = Duration::from_secs(10);

/// A parsed `dsa agent` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommand {
    pub verb: String,
    pub words: Vec<String>,
    pub task_id: i32,
    pub window: bool,
    pub window_size: bool,
    pub output: Option<String>,
    pub hold_ms: Option<u32>,
    pub duration_ms: Option<u32>,
    pub json: bool,
}

/// Reads the words after `dsa agent`.
pub fn parse(args: &[String], json: bool) -> Result<AgentCommand, String> {
    let mut command = AgentCommand {
        verb: String::new(),
        words: Vec::new(),
        task_id: 0,
        window: false,
        window_size: false,
        output: None,
        hold_ms: None,
        duration_ms: None,
        json,
    };
    let mut args = args.iter();
    let number = |flag: &str, value: Option<&String>| -> Result<u32, String> {
        value
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| format!("{flag} needs a whole number"))
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => command.json = true,
            "--window" => command.window = true,
            "--window-size" => command.window_size = true,
            "--task" => command.task_id = number("--task", args.next())? as i32,
            "--hold" => command.hold_ms = Some(number("--hold", args.next())?),
            "--ms" => command.duration_ms = Some(number("--ms", args.next())?),
            "-o" | "--output" => {
                command.output = Some(args.next().ok_or("-o needs the file to save to")?.clone())
            }
            word if command.verb.is_empty() => command.verb = word.to_string(),
            word => command.words.push(word.to_string()),
        }
    }
    if command.verb.is_empty() {
        return Err(AGENT_USAGE.to_string());
    }
    Ok(command)
}

fn err(error: ClientError) -> String {
    error.to_string()
}

fn float(word: &str) -> Result<f32, String> {
    word.parse()
        .map_err(|_| format!("{word:?} is not a number"))
}

fn point(words: &[String], at: usize) -> Result<types::AgentPoint, String> {
    match (words.get(at), words.get(at + 1)) {
        (Some(x), Some(y)) => Ok(types::AgentPoint {
            x: float(x)?,
            y: float(y)?,
        }),
        _ => Err(format!("the point is missing\n{AGENT_USAGE}")),
    }
}

/// A path written as "x,y;x,y;...".
fn path(word: &str) -> Result<types::AgentPath, String> {
    let mut points = Vec::new();
    for pair in word.split(';').filter(|pair| !pair.is_empty()) {
        let (x, y) = pair
            .split_once(',')
            .ok_or_else(|| format!("{pair:?} is not a point such as 100,200"))?;
        points.push(types::AgentPoint {
            x: float(x)?,
            y: float(y)?,
        });
    }
    Ok(types::AgentPath { points })
}

/// The gesture a verb asks for, from the words after its package.
pub fn gesture(
    verb: &str,
    words: &[String],
    hold_ms: Option<u32>,
    duration_ms: Option<u32>,
) -> Result<agent_input::Gesture, String> {
    use agent_input::Gesture as G;
    let line = |from: usize| -> Result<types::AgentFingers, String> {
        let start = point(words, from)?;
        let end = point(words, from + 2)?;
        Ok(types::AgentFingers {
            paths: vec![types::AgentPath {
                points: vec![start, end],
            }],
            duration_ms: duration_ms.unwrap_or(if verb == "swipe" { 300 } else { 600 }),
        })
    };
    let mouse = |click: bool, button: types::AgentButton| -> Result<G, String> {
        Ok(G::Mouse(types::AgentMouse {
            at: Some(point(words, 0)?),
            click,
            button: button as i32,
        }))
    };
    Ok(match verb {
        "tap" => G::Tap(types::AgentTap {
            at: Some(point(words, 0)?),
            hold_ms: hold_ms.unwrap_or(0),
        }),
        "long-press" => G::Tap(types::AgentTap {
            at: Some(point(words, 0)?),
            hold_ms: hold_ms.unwrap_or(800),
        }),
        "drag" | "swipe" => G::Fingers(line(0)?),
        "fingers" => {
            if words.is_empty() {
                return Err(format!("name each finger's path\n{AGENT_USAGE}"));
            }
            G::Fingers(types::AgentFingers {
                paths: words
                    .iter()
                    .map(|word| path(word))
                    .collect::<Result<_, _>>()?,
                duration_ms: duration_ms.unwrap_or(500),
            })
        }
        "pinch" => {
            let centre = point(words, 0)?;
            let from = float(
                words
                    .get(2)
                    .ok_or("the pinch's start distance is missing")?,
            )?;
            let to = float(words.get(3).ok_or("the pinch's end distance is missing")?)?;
            let finger = |sign: f32| types::AgentPath {
                points: vec![
                    types::AgentPoint {
                        x: centre.x + sign * from / 2.0,
                        y: centre.y,
                    },
                    types::AgentPoint {
                        x: centre.x + sign * to / 2.0,
                        y: centre.y,
                    },
                ],
            };
            G::Fingers(types::AgentFingers {
                paths: vec![finger(-1.0), finger(1.0)],
                duration_ms: duration_ms.unwrap_or(500),
            })
        }
        "move" => mouse(false, types::AgentButton::Primary)?,
        "click" => mouse(true, types::AgentButton::Primary)?,
        "right-click" => mouse(true, types::AgentButton::Secondary)?,
        "middle-click" => mouse(true, types::AgentButton::Tertiary)?,
        "wheel" => G::Wheel(types::AgentWheel {
            at: Some(point(words, 0)?),
            dx: float(
                words
                    .get(2)
                    .ok_or("the wheel's notches across are missing")?,
            )?,
            dy: float(words.get(3).ok_or("the wheel's notches up are missing")?)?,
        }),
        "key" => {
            let names: Vec<&str> = words.iter().map(String::as_str).collect();
            if names.is_empty() {
                return Err(format!(
                    "name the keys, such as Ctrl+A or Enter\n{AGENT_USAGE}"
                ));
            }
            G::Keys(types::AgentKeys {
                key_codes: dsx_window::keys::parse_key_names(&names)?,
            })
        }
        "text" => G::Text(words.join(" ")),
        other => return Err(format!("dsa agent has no command {other:?}\n{AGENT_USAGE}")),
    })
}

/// How long a gesture lasts, so its answer is waited for that long and a little more.
fn gesture_length(gesture: &agent_input::Gesture) -> Duration {
    use agent_input::Gesture as G;
    Duration::from_millis(u64::from(match gesture {
        G::Tap(tap) => tap.hold_ms.max(100),
        G::Fingers(fingers) => fingers.duration_ms,
        _ => 100,
    }))
}

/// The node action a word names.
pub fn node_action(word: &str) -> Option<NodeAction> {
    Some(match word {
        "click" => NodeAction::Click,
        "long-click" => NodeAction::LongClick,
        "set-text" => NodeAction::SetText,
        "scroll-forward" => NodeAction::ScrollForward,
        "scroll-backward" => NodeAction::ScrollBackward,
        "focus" => NodeAction::Focus,
        "select" => NodeAction::Select,
        "expand" => NodeAction::Expand,
        "collapse" => NodeAction::Collapse,
        "show" => NodeAction::ShowOnScreen,
        _ => return None,
    })
}

fn action_word(action: NodeAction) -> &'static str {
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

/// An app's tree as an agent reads it: the task, how its coordinates map, and the nodes in
/// order, each with the ID it keeps while it and its window live, what it is, what it says, where it is in both coordinate
/// systems, and what can be done to it.
pub fn tree_json(answer: &types::AgentTreeAnswer, tree: &Tree) -> Value {
    let scale = if answer.scale > 0.0 {
        answer.scale
    } else {
        1.0
    };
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
            "window_bounds": [
                (b.left as f32 * scale).round(),
                (b.top as f32 * scale).round(),
                (b.right as f32 * scale).round(),
                (b.bottom as f32 * scale).round(),
            ],
            "enabled": node.states.enabled,
            "checkable": node.states.checkable,
            "checked": node.states.checked,
            "selected": node.states.selected,
            "scrollable": node.states.scrollable,
            "password": node.states.password,
            "editable": node.states.editable,
            "focused": tree.focused() == Some(id),
            "actions": node.actions.iter().map(|a| action_word(*a)).collect::<Vec<_>>(),
        }));
        for child in node.children.iter().rev() {
            stack.push((*child, depth + 1));
        }
    }
    json!({
        "task_id": answer.task_id,
        "package": answer.package_name,
        "android_width": answer.android_width,
        "android_height": answer.android_height,
        "scale": scale,
        "nodes": nodes,
    })
}

fn describe_tree(tree: &Value) -> String {
    let mut out = format!(
        "Task {} of {}: {}x{} Android pixels, shown at {}x\n",
        tree["task_id"],
        tree["package"].as_str().unwrap_or_default(),
        tree["android_width"],
        tree["android_height"],
        tree["scale"]
    );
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

/// What the next frame of a tree watch was.
enum Next {
    /// Nothing came in time.
    Nothing,
    /// A change of the tree, now applied, or something else the watch carries.
    Other,
    /// The result of an action.
    Result(types::AccessibilityActionResult),
}

/// A watch of an app's tree. The IDs an agent names nodes by do not depend on it: they are the
/// guest's own, and another watch finds the same nodes by them.
pub struct TreeWatch {
    connection: Box<dyn dsa_transport::Connection>,
    pub answer: types::AgentTreeAnswer,
    pub tree: Tree,
    next_request: u32,
}

impl TreeWatch {
    /// Begins watching `package`'s tree (task `task_id`, or its focused window) and waits for
    /// the whole tree.
    pub fn open(
        mut client: HostApiClient,
        package: &str,
        task_id: i32,
    ) -> Result<TreeWatch, String> {
        let answer = match client
            .exchange(
                request::Body::AgentWatchTree(types::AgentWatchTree {
                    package_name: package.to_string(),
                    task_id,
                }),
                client.timeout(),
            )
            .map_err(err)?
        {
            response::Body::AgentTreeAnswer(answer) => answer,
            _ => return Err("the service did not answer with the app's task".into()),
        };
        let mut watch = TreeWatch {
            connection: client.into_connection(),
            answer,
            tree: Tree::new(),
            next_request: 1,
        };
        let deadline = Instant::now() + TREE_WAIT;
        while watch.tree.epoch().is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the app sent no accessibility tree in time".into());
            }
            watch.next(left)?;
        }
        Ok(watch)
    }

    /// Takes the next frame the service sends, waiting at most `timeout`.
    fn next(&mut self, timeout: Duration) -> Result<Next, String> {
        let frame = match self.connection.recv(Some(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(Next::Nothing),
            Err(error) => return Err(format!("the watch of the app's tree ended: {error}")),
        };
        match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::AccessibilityTree(tree)),
            }) => {
                let update = TreeUpdate::from_host_api(tree)?;
                if let Err(why) = self.tree.apply(update) {
                    return Err(format!("the app's tree did not add up: {why:?}"));
                }
                Ok(Next::Other)
            }
            Ok(Envelope {
                body: Some(Body::AccessibilityActionResult(result)),
            }) => Ok(Next::Result(result)),
            Ok(_) => Ok(Next::Other),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Takes every change that has already come, without waiting for more. An error when the
    /// watch has ended.
    pub fn catch_up(&mut self) -> Result<(), String> {
        loop {
            if let Next::Nothing = self.next(Duration::ZERO)? {
                return Ok(());
            }
        }
    }

    /// Does `action` on the node whose ID is `node` and waits for the app's answer.
    pub fn act(&mut self, node: &str, action: NodeAction, text: &str) -> Result<(), String> {
        let epoch = self.tree.epoch().unwrap_or_default();
        let node_id = self.tree.by_stable_id(node).ok_or_else(|| {
            format!("the app shows no node {node} now; read the tree again for what it shows")
        })?;
        let request_id = self.next_request;
        self.next_request += 1;
        let request = ActionRequest {
            epoch,
            node_id,
            action,
            text: text.to_string(),
            request_id,
            ..ActionRequest::default()
        };
        send(
            &mut *self.connection,
            Body::AccessibilityAction(request.to_host_api()),
        )
        .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + TREE_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the app did not answer the action in time".into());
            }
            if let Next::Result(result) = self.next(left)? {
                if result.request_id != request_id {
                    continue;
                }
                return if result.done {
                    Ok(())
                } else {
                    Err(if result.error.is_empty() {
                        "the app did not do it".into()
                    } else {
                        result.error
                    })
                };
            }
        }
    }

    pub fn json(&self) -> Value {
        tree_json(&self.answer, &self.tree)
    }
}

/// Asks for a picture of the app's window.
pub fn capture(
    client: &mut HostApiClient,
    package: &str,
    task_id: i32,
    window_size: bool,
) -> Result<types::AppCapture, String> {
    let size = if window_size {
        types::CaptureSize::Window
    } else {
        types::CaptureSize::Android
    };
    match client
        .exchange(
            request::Body::CaptureApp(types::CaptureApp {
                package_name: package.to_string(),
                task_id,
                size: size as i32,
            }),
            client.timeout(),
        )
        .map_err(err)?
    {
        response::Body::AppCapture(capture) => Ok(capture),
        _ => Err("the service did not answer with a picture".into()),
    }
}

/// Sends a gesture to the app and waits until it is done.
pub fn input(
    client: &mut HostApiClient,
    package: &str,
    task_id: i32,
    window: bool,
    gesture: agent_input::Gesture,
) -> Result<(), String> {
    let wait = gesture_length(&gesture) + INPUT_SLACK;
    let space = if window {
        types::AgentSpace::Window
    } else {
        types::AgentSpace::Android
    };
    client
        .exchange(
            request::Body::AgentInput(types::AgentInput {
                package_name: package.to_string(),
                task_id,
                space: space as i32,
                gesture: Some(gesture),
            }),
            wait,
        )
        .map_err(err)?;
    Ok(())
}

/// Opens `package` for an agent, once the owner allows it.
pub fn launch(client: &mut HostApiClient, package: &str) -> Result<(), String> {
    client
        .exchange(
            request::Body::AgentLaunchApp(types::AgentLaunchApp {
                package_name: package.to_string(),
            }),
            client.timeout(),
        )
        .map_err(err)?;
    Ok(())
}

/// The apps the owner lets agents use, each with its open windows. Windows of other apps are
/// left out: their titles are not the agent's to read.
pub fn agent_apps(client: &mut HostApiClient) -> Result<Value, String> {
    let access = access(
        client,
        request::Body::GetAgentAccess(types::GetAgentAccess {}),
    )?;
    let list = client.tasks().map_err(err)?;
    Ok(json!({
        "stopped": access.stopped,
        "apps": access.allowed.iter().map(|package| json!({
            "package": package,
            "tasks": list.tasks.iter()
                .filter(|task| task.package_name == *package && !task.is_overlay())
                .map(|task| crate::task_json(&list, task))
                .collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    }))
}

fn describe_agent_apps(apps: &Value) -> String {
    let mut out = String::new();
    for app in apps["apps"].as_array().into_iter().flatten() {
        out.push_str(app["package"].as_str().unwrap_or_default());
        for task in app["tasks"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "\n  task {}: {} {}x{}",
                task["task_id"],
                task["label"].as_str().unwrap_or_default(),
                task["width"],
                task["height"]
            ));
        }
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str("No app is allowed (dsa agent allow <package> allows one)");
    }
    out.trim_end().to_string()
}

/// What the owner allows agents, and what they did. Allowing an app or letting stopped agents
/// go on waits for the owner to confirm it on the screen.
pub fn access(
    client: &mut HostApiClient,
    body: request::Body,
) -> Result<types::AgentAccess, String> {
    let wait = match &body {
        request::Body::SetAgentAccess(set) if set.allowed => OWNER_WAIT,
        request::Body::StopAgents(stop) if !stop.stopped => OWNER_WAIT,
        _ => client.timeout(),
    };
    match client
        .exchange(body, wait.max(client.timeout()))
        .map_err(err)?
    {
        response::Body::AgentAccess(access) => Ok(access),
        _ => Err("the service did not answer with what agents may use".into()),
    }
}

pub fn access_json(access: &types::AgentAccess) -> Value {
    json!({
        "allowed": access.allowed,
        "stopped": access.stopped,
        "in_use": access.in_use,
        "records": access.records.iter().map(|r| json!({
            "at": r.at,
            "caller": r.caller,
            "package": r.package_name,
            "task_id": r.task_id,
            "what": r.what,
            "refused": r.refused,
        })).collect::<Vec<_>>(),
    })
}

fn describe_access(access: &types::AgentAccess, with_log: bool) -> String {
    let mut out = String::new();
    out.push_str(if access.stopped {
        "AI agents are stopped (dsa agent resume lets them work again)\n"
    } else {
        "AI agents may work\n"
    });
    if access.allowed.is_empty() {
        out.push_str("No app is allowed (dsa agent allow <package> allows one)\n");
    } else {
        out.push_str(&format!("Allowed apps: {}\n", access.allowed.join(", ")));
    }
    if !access.in_use.is_empty() {
        out.push_str(&format!(
            "In use now: tasks {}\n",
            access
                .in_use
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if with_log {
        for r in &access.records {
            out.push_str(&format!(
                "{} {} task {} of {}: {}{}\n",
                r.at,
                r.caller,
                r.task_id,
                r.package_name,
                r.what,
                if r.refused.is_empty() {
                    String::new()
                } else {
                    format!(" (refused: {})", r.refused)
                }
            ));
        }
    }
    out.trim_end().to_string()
}

fn package(command: &AgentCommand) -> Result<String, String> {
    command.words.first().cloned().ok_or_else(|| {
        format!(
            "dsa agent {} needs the app's package\n{AGENT_USAGE}",
            command.verb
        )
    })
}

/// Runs a `dsa agent` command against the service `connect` reaches.
pub fn run(
    command: &AgentCommand,
    connector: &mut dyn Connector,
    connect: &dyn Fn(&mut dyn Connector) -> Result<HostApiClient, String>,
) -> Result<String, String> {
    if command.verb == "mcp" {
        return mcp(connector, connect);
    }
    let mut client = connect(connector)?;
    let json = command.json;
    match command.verb.as_str() {
        "access" | "log" | "allow" | "deny" | "stop" | "resume" => {
            let body = match command.verb.as_str() {
                "access" | "log" => request::Body::GetAgentAccess(types::GetAgentAccess {}),
                "allow" | "deny" => request::Body::SetAgentAccess(types::SetAgentAccess {
                    package_name: package(command)?,
                    allowed: command.verb == "allow",
                }),
                _ => request::Body::StopAgents(types::StopAgents {
                    stopped: command.verb == "stop",
                }),
            };
            let access = access(&mut client, body)?;
            Ok(if json {
                access_json(&access).to_string()
            } else {
                describe_access(&access, command.verb == "log")
            })
        }
        "apps" => {
            let apps = agent_apps(&mut client)?;
            Ok(if json {
                apps.to_string()
            } else {
                describe_agent_apps(&apps)
            })
        }
        "launch" => {
            let package = package(command)?;
            launch(&mut client, &package)?;
            Ok(if json {
                json!({ "package": package, "launched": true }).to_string()
            } else {
                format!("Opened {package}")
            })
        }
        "tree" => {
            let watch = TreeWatch::open(client, &package(command)?, command.task_id)?;
            let tree = watch.json();
            Ok(if json {
                tree.to_string()
            } else {
                describe_tree(&tree)
            })
        }
        "act" => {
            let package = package(command)?;
            let node = command
                .words
                .get(1)
                .ok_or_else(|| format!("dsa agent act needs the node's ID\n{AGENT_USAGE}"))?;
            let word = command.words.get(2).map(String::as_str).unwrap_or("click");
            let action = node_action(word)
                .ok_or_else(|| format!("{word:?} is not an action\n{AGENT_USAGE}"))?;
            let text = command
                .words
                .get(3..)
                .map(|w| w.join(" "))
                .unwrap_or_default();
            let mut watch = TreeWatch::open(client, &package, command.task_id)?;
            watch.act(node, action, &text)?;
            Ok(if json {
                json!({ "package": package, "node": node, "action": word, "done": true })
                    .to_string()
            } else {
                format!("Did {word} on node {node} of {package}")
            })
        }
        "shot" => {
            let package = package(command)?;
            let shot = capture(&mut client, &package, command.task_id, command.window_size)?;
            if let Some(path) = &command.output {
                std::fs::write(path, &shot.png).map_err(|e| format!("{path}: {e}"))?;
            }
            let meta = json!({
                "task_id": shot.task_id,
                "package": shot.package_name,
                "width": shot.width,
                "height": shot.height,
                "android_width": shot.android_width,
                "android_height": shot.android_height,
                "scale": shot.scale,
                "secure": shot.secure,
                "file": command.output,
            });
            Ok(if json {
                let mut meta = meta;
                if command.output.is_none() {
                    meta["png_base64"] = Value::String(crate::base64(&shot.png));
                }
                meta.to_string()
            } else {
                match &command.output {
                    Some(path) => format!(
                        "Saved a {}x{} picture of {} to {path}{}",
                        shot.width,
                        shot.height,
                        shot.package_name,
                        if shot.secure {
                            " (black: the app shows a secure screen)"
                        } else {
                            ""
                        }
                    ),
                    None => return Err("dsa agent shot needs -o <file.png>, or --json".into()),
                }
            })
        }
        verb => {
            let package = package(command)?;
            let gesture = gesture(
                verb,
                &command.words[1..],
                command.hold_ms,
                command.duration_ms,
            )?;
            input(
                &mut client,
                &package,
                command.task_id,
                command.window,
                gesture,
            )?;
            Ok(if json {
                json!({ "package": package, "done": verb }).to_string()
            } else {
                format!("Did {verb} in {package}")
            })
        }
    }
}

/// The tools the MCP server offers.
fn mcp_tools() -> Value {
    let app = json!({
        "package": { "type": "string", "description": "The app's package, such as com.android.settings" },
        "task_id": { "type": "integer", "description": "One of the app's windows; its focused one when left out" },
    });
    let with = |extra: Value, required: &[&str]| {
        let mut properties = app.clone();
        for (key, value) in extra.as_object().unwrap() {
            properties[key] = value.clone();
        }
        let mut required: Vec<&str> = required.to_vec();
        required.insert(0, "package");
        json!({ "type": "object", "properties": properties, "required": required })
    };
    let xy = json!({
        "x": { "type": "number" }, "y": { "type": "number" },
        "window": { "type": "boolean", "description": "x and y are window pixels, not Android pixels" },
    });
    let mut gesture = xy.clone();
    gesture["kind"] = json!({ "type": "string", "enum": ["tap", "long-press", "move", "click", "right-click", "middle-click"] });
    gesture["hold_ms"] = json!({ "type": "integer" });
    json!([
        { "name": "app_list", "description": "The apps the owner lets agents use, each with its open windows (tasks).", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "app_launch", "description": "Opens an app, or shows its window when it is open.", "inputSchema": with(json!({}), &[]) },
        { "name": "app_tree", "description": "The app's accessibility tree: each node's ID, what it is, its name, text and content description, its bounds in Android and window pixels, and its actions. A node keeps its ID while it and its window live.", "inputSchema": with(json!({}), &[]) },
        { "name": "app_screenshot", "description": "A picture of the app's window alone (covered or minimized windows too). Black when the app shows a secure screen.", "inputSchema": with(json!({ "window_size": { "type": "boolean" } }), &[]) },
        { "name": "app_act", "description": "Does an accessibility action on a node of the app's tree.", "inputSchema": with(json!({ "node": { "type": "string", "description": "The node's id from app_tree" }, "action": { "type": "string", "enum": ["click", "long-click", "focus", "scroll-forward", "scroll-backward", "expand", "collapse", "select", "show", "set-text"] }, "text": { "type": "string" } }), &["node", "action"]) },
        { "name": "app_pointer", "description": "A tap, long press, mouse move or click at a point of the app. The owner's pointer does not move.", "inputSchema": with(gesture, &["kind", "x", "y"]) },
        { "name": "app_fingers", "description": "One or more fingers along paths together: a drag, a swipe, a pinch.", "inputSchema": with(json!({ "paths": { "type": "array", "items": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 } } }, "duration_ms": { "type": "integer" }, "window": { "type": "boolean" } }), &["paths"]) },
        { "name": "app_wheel", "description": "Turns the mouse wheel over a point, in notches.", "inputSchema": with({ let mut w = xy.clone(); w["dx"] = json!({ "type": "number" }); w["dy"] = json!({ "type": "number" }); w }, &["x", "y", "dy"]) },
        { "name": "app_keys", "description": "Presses keys together, such as [\"Ctrl+A\"] or [\"Enter\"].", "inputSchema": with(json!({ "keys": { "type": "array", "items": { "type": "string" } } }), &["keys"]) },
        { "name": "app_text", "description": "Types text into the app's focused field, any language.", "inputSchema": with(json!({ "text": { "type": "string" } }), &["text"]) },
        { "name": "agent_access", "description": "Which apps the owner lets agents use, whether agents are stopped, and what agents did.", "inputSchema": { "type": "object", "properties": {} } },
    ])
}

/// Serves the tools on standard input and output, one JSON-RPC message per line, until input
/// ends. Each app's tree watch stays open while the server runs, so a later look at the tree
/// needs no whole read of it.
fn mcp(
    connector: &mut dyn Connector,
    connect: &dyn Fn(&mut dyn Connector) -> Result<HostApiClient, String>,
) -> Result<String, String> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut trees: std::collections::HashMap<(String, i32), TreeWatch> = Default::default();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(e) => {
                let reply = json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } });
                writeln!(stdout, "{reply}").map_err(|e| e.to_string())?;
                stdout.flush().map_err(|e| e.to_string())?;
                continue;
            }
        };
        let Some(id) = message.get("id").cloned() else {
            // A notification needs no answer.
            continue;
        };
        let method = message["method"].as_str().unwrap_or_default();
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "dsa-agent", "version": env!("CARGO_PKG_VERSION") },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": mcp_tools() })),
            "tools/call" => {
                let name = message["params"]["name"].as_str().unwrap_or_default();
                let args = &message["params"]["arguments"];
                Ok(match mcp_call(name, args, connector, connect, &mut trees) {
                    Ok(content) => json!({ "content": content, "isError": false }),
                    Err(why) => {
                        json!({ "content": [{ "type": "text", "text": why }], "isError": true })
                    }
                })
            }
            other => Err(json!({ "code": -32601, "message": format!("no method {other}") })),
        };
        let reply = match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
        };
        writeln!(stdout, "{reply}").map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
    }
    Ok(String::new())
}

fn mcp_call(
    name: &str,
    args: &Value,
    connector: &mut dyn Connector,
    connect: &dyn Fn(&mut dyn Connector) -> Result<HostApiClient, String>,
    trees: &mut std::collections::HashMap<(String, i32), TreeWatch>,
) -> Result<Value, String> {
    let package = args["package"].as_str().unwrap_or_default().to_string();
    let task_id = args["task_id"].as_i64().unwrap_or(0) as i32;
    let window = args["window"].as_bool().unwrap_or(false);
    let text = |value: Value| Ok(json!([{ "type": "text", "text": value.to_string() }]));
    let num = |key: &str| -> Result<String, String> {
        args[key]
            .as_f64()
            .map(|v| v.to_string())
            .ok_or_else(|| format!("{key} is missing"))
    };
    match name {
        "agent_access" => {
            let mut client = connect(connector)?;
            text(access_json(&access(
                &mut client,
                request::Body::GetAgentAccess(types::GetAgentAccess {}),
            )?))
        }
        "app_list" => text(agent_apps(&mut connect(connector)?)?),
        "app_launch" => {
            launch(&mut connect(connector)?, &package)?;
            text(json!({ "launched": true }))
        }
        "app_tree" | "app_act" => {
            let key = (package.clone(), task_id);
            // A watch that ended (the owner stopped agents, or the app closed) is opened again.
            if trees
                .get_mut(&key)
                .is_some_and(|watch| watch.catch_up().is_err())
            {
                trees.remove(&key);
            }
            if !trees.contains_key(&key) {
                let watch = TreeWatch::open(connect(connector)?, &package, task_id)?;
                trees.insert(key.clone(), watch);
            }
            let watch = trees.get_mut(&key).expect("just opened");
            if name == "app_tree" {
                return text(watch.json());
            }
            let node = args["node"].as_str().ok_or("node is missing")?;
            let word = args["action"].as_str().unwrap_or("click");
            let action = node_action(word).ok_or_else(|| format!("{word:?} is not an action"))?;
            let result = watch.act(node, action, args["text"].as_str().unwrap_or_default());
            if result.is_err() {
                trees.remove(&key);
            }
            result?;
            text(json!({ "done": true }))
        }
        "app_screenshot" => {
            let mut client = connect(connector)?;
            let shot = capture(
                &mut client,
                &package,
                task_id,
                args["window_size"].as_bool().unwrap_or(false),
            )?;
            Ok(json!([
                { "type": "image", "mimeType": "image/png", "data": crate::base64(&shot.png) },
                { "type": "text", "text": json!({
                    "task_id": shot.task_id, "width": shot.width, "height": shot.height,
                    "android_width": shot.android_width, "android_height": shot.android_height,
                    "scale": shot.scale, "secure": shot.secure,
                }).to_string() },
            ]))
        }
        _ => {
            let (verb, words): (String, Vec<String>) = match name {
                "app_pointer" => (
                    args["kind"].as_str().unwrap_or("tap").to_string(),
                    vec![num("x")?, num("y")?],
                ),
                "app_fingers" => {
                    let paths = args["paths"].as_array().ok_or("paths is missing")?;
                    let words = paths
                        .iter()
                        .map(|path| {
                            path.as_array()
                                .into_iter()
                                .flatten()
                                .map(|p| format!("{},{}", p[0], p[1]))
                                .collect::<Vec<_>>()
                                .join(";")
                        })
                        .collect();
                    ("fingers".into(), words)
                }
                "app_wheel" => (
                    "wheel".into(),
                    vec![
                        num("x")?,
                        num("y")?,
                        args["dx"].as_f64().unwrap_or(0.0).to_string(),
                        num("dy")?,
                    ],
                ),
                "app_keys" => (
                    "key".into(),
                    args["keys"]
                        .as_array()
                        .ok_or("keys is missing")?
                        .iter()
                        .filter_map(|k| k.as_str().map(str::to_string))
                        .collect(),
                ),
                "app_text" => (
                    "text".into(),
                    vec![args["text"].as_str().ok_or("text is missing")?.to_string()],
                ),
                other => return Err(format!("there is no tool {other}")),
            };
            let gesture = gesture(
                &verb,
                &words,
                args["hold_ms"].as_u64().map(|v| v as u32),
                args["duration_ms"].as_u64().map(|v| v as u32),
            )?;
            let mut client = connect(connector)?;
            input(&mut client, &package, task_id, window, gesture)?;
            text(json!({ "done": verb }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn fr45_agent_commands_parse_their_options() {
        let command = parse(&words("tap com.example 10 20 --window --task 7"), false).unwrap();
        assert_eq!(command.verb, "tap");
        assert_eq!(command.words, words("com.example 10 20"));
        assert!(command.window);
        assert_eq!(command.task_id, 7);
        assert!(parse(&[], false).is_err());
    }

    #[test]
    fn fr45_a_pinch_is_two_fingers_about_its_centre() {
        let gesture = gesture("pinch", &words("100 200 50 150"), None, None).unwrap();
        let agent_input::Gesture::Fingers(fingers) = gesture else {
            panic!("a pinch is fingers")
        };
        assert_eq!(fingers.paths.len(), 2);
        assert_eq!(fingers.paths[0].points[0].x, 75.0);
        assert_eq!(fingers.paths[1].points[1].x, 175.0);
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
        let answer = types::AgentTreeAnswer {
            scale: 2.0,
            ..Default::default()
        };
        // Two commands, two watches: the numbers the watches use differ, the IDs do not.
        let (one, other) = (tree(1, 1), tree(9, 40));
        assert_eq!(one.by_stable_id("1f-b"), Some(2));
        assert_eq!(other.by_stable_id("1f-b"), Some(41));
        assert_eq!(other.by_stable_id("1f-c"), None);
        assert_eq!(other.by_stable_id(""), None);
        let (one, other) = (tree_json(&answer, &one), tree_json(&answer, &other));
        assert_eq!(one, other);
        assert_eq!(one["nodes"][1]["id"], "1f-b");
        assert_eq!(one["nodes"][1]["content_desc"], "Send");
    }

    #[test]
    fn fr45_the_mcp_tools_do_what_the_commands_do() {
        let tools = mcp_tools();
        let names: Vec<&str> = tools
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        for name in [
            "app_list",
            "app_launch",
            "app_tree",
            "app_screenshot",
            "app_act",
            "app_pointer",
            "app_fingers",
            "app_keys",
            "app_text",
        ] {
            assert!(names.contains(&name), "{name}");
        }
        // An agent cannot let itself in from here.
        assert!(!names.iter().any(|name| name.contains("allow")));
    }

    #[test]
    fn fr45_a_finger_path_reads_points() {
        let path = path("1,2;3,4").unwrap();
        assert_eq!(path.points.len(), 2);
        assert_eq!(path.points[1].y, 4.0);
        assert!(super::path("1").is_err());
    }
}
