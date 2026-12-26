//! `dsa mcp --app <package>`: the commands for an app's window as a Model Context Protocol
//! server on standard input and output, one JSON-RPC message a line. It is `dsa tasks`,
//! `launch`, `tree`, `screenshot`, `tap`, `drag`, `move`, `scroll`, `key` and `text` over the
//! same requests, for the apps it was started with and no other. Nothing is kept once it ends.

use std::io::{BufRead, Write};
use std::sync::{mpsc, Arc, Mutex};

use dsa_host_core::host_api::{ClientError, InputStream};
use dsx_window::gestures::{Gesture, Space, DRAG_MS};
use dsx_window::screenshot::ScreenshotSize;
use serde_json::{json, Value};

use crate::app_screen::{
    action_word, app_task, mouse_button, send_steps, send_text, steps, tree_json, window_scale,
    TapOptions, TreeWatch, NODE_ACTIONS,
};
use crate::Connect;

/// What a server started without an app says.
const NO_APPS: &str = "no app was named when this server was started, so it can use none; start \
     it with the apps to use, such as dsa mcp --app com.android.settings";

/// The versions of the protocol this server speaks, the newest first. They differ in nothing it
/// uses.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The tools, whose `package` is one of `apps`. None without an app.
fn tools(apps: &[String]) -> Value {
    if apps.is_empty() {
        return json!([]);
    }
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        let mut all = json!({ "package": { "type": "string", "enum": apps } });
        for (key, value) in properties.as_object().into_iter().flatten() {
            all[key] = value.clone();
        }
        let required: Vec<&str> = std::iter::once("package")
            .chain(required.iter().copied())
            .collect();
        json!({
            "name": name,
            "description": description,
            "inputSchema": { "type": "object", "properties": all, "required": required },
        })
    };
    let number = json!({ "type": "number" });
    let window = json!({
        "type": "boolean",
        "description": "The points are window pixels, not Android pixels",
    });
    let at = json!({ "x": number, "y": number, "window": window });
    let mut tap = at.clone();
    tap["touch"] = json!({ "type": "boolean", "description": "A finger instead of the mouse" });
    tap["button"] = json!({ "type": "string", "enum": ["primary", "secondary", "middle"] });
    tap["hold_ms"] = json!({ "type": "integer", "description": "Long enough is a long press" });
    let mut scroll = at.clone();
    scroll["dx"] = number.clone();
    scroll["dy"] = number.clone();
    let path = json!({
        "type": "array",
        "items": { "type": "array", "items": number, "minItems": 2, "maxItems": 2 },
    });
    json!([
        {
            "name": "tasks",
            "description": "The open windows (tasks) of the apps this server is for.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        tool("launch", "Opens the app, or shows its window when it is open.", json!({}), &[]),
        tool(
            "tree",
            "The app's accessibility tree: each node's ID, what it is, its name, text and content \
             description, its bounds in Android and window pixels, and its actions. A node keeps \
             its ID while it and its window live.",
            json!({}),
            &[],
        ),
        tool(
            "tree_action",
            "Does an accessibility action on a node of the app's tree.",
            json!({
                "node": { "type": "string", "description": "The node's id from tree" },
                "action": {
                    "type": "string",
                    "enum": NODE_ACTIONS.map(action_word),
                },
                "value": {
                    "type": "string",
                    "description": "The text of set-text, the number of set-progress, \"start \
                        end\" of set-selection or \"row column\" of scroll-to-position",
                },
            }),
            &["node", "action"],
        ),
        tool(
            "screenshot",
            "A picture of the app's window alone, covered or minimized too. A point of it is the \
             point the other tools take. Black when the app shows a secure screen.",
            json!({
                "window_size": {
                    "type": "boolean",
                    "description": "In window pixels, not Android pixels",
                },
            }),
            &[],
        ),
        tool("tap", "Presses and releases at a point of the app.", tap, &["x", "y"]),
        tool(
            "drag",
            "Fingers along paths, all together: one is a drag or a swipe, two a pinch.",
            json!({
                "paths": { "type": "array", "items": path },
                "ms": { "type": "integer" },
                "window": window,
            }),
            &["paths"],
        ),
        tool("move", "Moves the mouse over a point of the app.", at, &["x", "y"]),
        tool(
            "scroll",
            "Turns the wheel over a point of the app, in notches: up and right are positive.",
            scroll,
            &["x", "y", "dx", "dy"],
        ),
        tool(
            "key",
            "Presses keys together, such as [\"Ctrl+A\"] or [\"Enter\"], and releases them.",
            json!({
                "keys": { "type": "array", "items": { "type": "string" } },
                "hold_ms": { "type": "integer" },
            }),
            &["keys"],
        ),
        tool(
            "text",
            "Types text into the app's focused field, in any language.",
            json!({ "text": { "type": "string" } }),
            &["text"],
        ),
    ])
}

/// The server: the apps it is for, and what stays open between its calls.
struct Server<'a, 'c> {
    apps: &'a [String],
    connect: &'a mut Connect<'c>,
    client: Arc<Mutex<Client>>,
    /// The input, so the mouse stays over the app where a call left it.
    input: Option<InputStream>,
}

/// The program this server is for, as its end of standard input shows it.
#[derive(Default)]
struct Client {
    /// It closed its end: nobody is there for an answer, or for what an app is made to do.
    gone: bool,
    /// A call that uses an app runs.
    calling: bool,
}

impl Client {
    fn of(client: &Mutex<Client>) -> std::sync::MutexGuard<'_, Client> {
        client.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Serves `apps` until standard input ends. Standard input is read on a thread of its own, so
/// its end is seen while a call holds a finger or a key down: the process then ends at once, and
/// with its connections the service lets go of whatever they held.
pub fn serve(apps: &[String], connect: &mut Connect<'_>) -> Result<String, String> {
    let client = Arc::new(Mutex::new(Client::default()));
    let (read, lines) = mpsc::channel();
    let reader = Arc::clone(&client);
    std::thread::Builder::new()
        .name("dsa-mcp-input".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if read.send(line).is_err() {
                    return;
                }
            }
            let mut client = Client::of(&reader);
            client.gone = true;
            if client.calling {
                std::process::exit(0);
            }
        })
        .map_err(|e| format!("could not read standard input: {e}"))?;
    let mut server = Server {
        apps,
        connect,
        client,
        input: None,
    };
    let mut stdout = std::io::stdout();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.answer(&line) {
            writeln!(stdout, "{reply}").map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(String::new())
}

impl Server<'_, '_> {
    /// The answer to one message; none to a notification.
    fn answer(&mut self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(e) => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": e.to_string() },
                }))
            }
        };
        let id = message.get("id")?.clone();
        let params = &message["params"];
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => json!({
                // The version asked for when this server speaks it, else the newest it does.
                "protocolVersion": VERSIONS
                    .into_iter()
                    .find(|version| params["protocolVersion"] == *version)
                    .unwrap_or(VERSIONS[0]),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "dsa", "version": env!("CARGO_PKG_VERSION") },
                "instructions": if self.apps.is_empty() {
                    NO_APPS.to_string()
                } else {
                    format!("The Android apps this server is for: {}", self.apps.join(", "))
                },
            }),
            "ping" => json!({}),
            "tools/list" => json!({ "tools": tools(self.apps) }),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                let called = match self.begin_call() {
                    Ok(()) => self.call(name, &params["arguments"]),
                    Err(why) => Err(why),
                };
                Client::of(&self.client).calling = false;
                match called {
                    Ok(content) => json!({ "content": content, "isError": false }),
                    Err(why) => json!({
                        "content": [{ "type": "text", "text": why }],
                        "isError": true,
                    }),
                }
            }
            other => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("no method {other}") },
                }))
            }
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// Says a call runs from now on, so the end of the client ends it. Refused when the client
    /// is gone already: an app does nothing for nobody.
    fn begin_call(&mut self) -> Result<(), String> {
        let mut client = Client::of(&self.client);
        if client.gone {
            return Err("standard input ended".into());
        }
        client.calling = true;
        Ok(())
    }

    /// The app a call names, which must be one of the server's.
    fn package(&self, args: &Value) -> Result<String, String> {
        let package = args["package"].as_str().ok_or("package is missing")?;
        if self.apps.iter().any(|app| app == package) {
            return Ok(package.to_string());
        }
        Err(format!(
            "{package} is not an app this server was started for ({}); start it with --app \
             {package} to use that app",
            self.apps.join(", ")
        ))
    }

    fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        if self.apps.is_empty() {
            return Err(NO_APPS.into());
        }
        let text = |value: Value| Ok(json!([{ "type": "text", "text": value.to_string() }]));
        let number = |key: &str| {
            args[key]
                .as_f64()
                .map(|value| value as f32)
                .ok_or_else(|| format!("{key} is missing"))
        };
        let milliseconds = |key: &str| match &args[key] {
            Value::Null => Ok(None),
            value => value
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .map(Some)
                .ok_or_else(|| format!("{key} is a whole number of milliseconds")),
        };
        let flag = |key: &str| args[key].as_bool().unwrap_or(false);
        let space = if flag("window") {
            Space::Window
        } else {
            Space::Android
        };
        if name == "tasks" {
            let mut list = (self.connect)()?.tasks().map_err(|e| e.to_string())?;
            list.tasks
                .retain(|task| self.apps.contains(&task.package_name));
            return text(crate::tasks_json(&list));
        }
        let package = self.package(args)?;
        match name {
            "launch" => {
                crate::allow_foreground();
                (self.connect)()?
                    .launch_app(&package)
                    .map_err(|e| e.to_string())?;
                text(json!({ "package": package }))
            }
            "tree" => {
                let mut client = (self.connect)()?;
                let task = app_task(&mut client, &package)?;
                let scale = window_scale(&mut client, task.task_id)?;
                // Watched for this call alone: Android reads the app's nodes only while a watch
                // lasts, and the nodes' IDs are the same in the next.
                let watch = TreeWatch::open(client, task.task_id)?;
                text(tree_json(&task, scale, &watch.tree))
            }
            "tree_action" => {
                let node = args["node"].as_str().ok_or("node is missing")?;
                let action = args["action"].as_str().ok_or("action is missing")?;
                let mut client = (self.connect)()?;
                let task = app_task(&mut client, &package)?;
                window_scale(&mut client, task.task_id)?;
                TreeWatch::open(client, task.task_id)?.act(
                    node,
                    action,
                    args["value"].as_str().unwrap_or_default(),
                )?;
                text(json!({ "task_id": task.task_id }))
            }
            "screenshot" => {
                let size = if flag("window_size") {
                    ScreenshotSize::Window
                } else {
                    ScreenshotSize::Android
                };
                let mut client = (self.connect)()?;
                let task = app_task(&mut client, &package)?;
                let shot = client
                    .take_screenshot(task.task_id, size, false)
                    .map_err(|e| e.to_string())?;
                let about = json!({
                    "task_id": task.task_id,
                    "width": shot.width,
                    "height": shot.height,
                    "android_width": shot.android_width,
                    "android_height": shot.android_height,
                    "scale": shot.scale,
                    "secure": shot.secure,
                });
                Ok(json!([
                    { "type": "image", "mimeType": "image/png", "data": crate::base64(&shot.png) },
                    { "type": "text", "text": about.to_string() },
                ]))
            }
            "tap" => {
                let options = TapOptions {
                    touch: flag("touch"),
                    button: args["button"].as_str().map(mouse_button).transpose()?,
                    hold_ms: milliseconds("hold_ms")?,
                    space,
                };
                self.point(
                    &package,
                    space,
                    options.gesture((number("x")?, number("y")?))?,
                )
            }
            "drag" => {
                let paths = serde_json::from_value(args["paths"].clone()).map_err(|e| {
                    format!("paths is a list of [x, y] points for each finger: {e}")
                })?;
                let duration_ms = milliseconds("ms")?.unwrap_or(DRAG_MS);
                self.point(&package, space, Gesture::Drag { paths, duration_ms })
            }
            "move" => {
                let to = (number("x")?, number("y")?);
                self.point(&package, space, Gesture::Move { to })
            }
            "scroll" => {
                let gesture = Gesture::Scroll {
                    at: (number("x")?, number("y")?),
                    dx: number("dx")?,
                    dy: number("dy")?,
                };
                self.point(&package, space, gesture)
            }
            "key" => {
                let names: Vec<&str> = args["keys"]
                    .as_array()
                    .ok_or("keys is missing")?
                    .iter()
                    .map(|key| key.as_str().ok_or("each key is a name, such as Enter"))
                    .collect::<Result<_, _>>()?;
                let key_codes = dsa_host_core::keys::parse_key_names(&names)?;
                let pressed = (self.connect)()?
                    .press_keys(&package, &key_codes, milliseconds("hold_ms")?.unwrap_or(0))
                    .map_err(|e| e.to_string())?;
                text(json!({ "mapped": pressed.mapped, "key_events": pressed.key_events }))
            }
            "text" => {
                let typed = args["text"].as_str().ok_or("text is missing")?;
                let mut client = (self.connect)()?;
                let task = app_task(&mut client, &package)?;
                window_scale(&mut client, task.task_id)?;
                self.send(|stream| send_text(stream, task.task_id, typed))?;
                text(json!({ "task_id": task.task_id }))
            }
            other => Err(format!("there is no tool {other}")),
        }
    }

    fn point(&mut self, package: &str, space: Space, gesture: Gesture) -> Result<Value, String> {
        let mut client = (self.connect)()?;
        let task = app_task(&mut client, package)?;
        let steps = steps(&mut client, &task, space, &gesture)?;
        self.send(|stream| send_steps(stream, &steps))?;
        Ok(json!([{ "type": "text", "text": json!({ "task_id": task.task_id }).to_string() }]))
    }

    /// Sends input on the connection kept for it, or a new one when there is none. One that
    /// breaks is let go, so the next call opens another.
    fn send(
        &mut self,
        send: impl FnOnce(&mut InputStream) -> Result<(), ClientError>,
    ) -> Result<(), String> {
        let mut stream = match self.input.take() {
            Some(stream) => stream,
            None => (self.connect)()?
                .stream_input()
                .map_err(|e| e.to_string())?,
        };
        send(&mut stream).map_err(|e| e.to_string())?;
        self.input = Some(stream);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(apps: &[&str], message: Value) -> Value {
        let apps: Vec<String> = apps.iter().map(|app| app.to_string()).collect();
        let mut connect = || Err("no service here".to_string());
        let mut server = Server {
            apps: &apps,
            connect: &mut connect,
            client: Arc::default(),
            input: None,
        };
        server.answer(&message.to_string()).unwrap()
    }

    fn call(apps: &[&str], name: &str, arguments: Value) -> String {
        let answer = ask(
            apps,
            json!({
                "id": 1, "method": "tools/call",
                "params": { "name": name, "arguments": arguments },
            }),
        );
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn fr45_mcp_gives_the_commands_for_the_named_apps() {
        let list = ask(
            &["com.a", "com.b"],
            json!({ "id": 1, "method": "tools/list" }),
        );
        let tools = list["result"]["tools"].as_array().unwrap().clone();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "tasks",
                "launch",
                "tree",
                "tree_action",
                "screenshot",
                "tap",
                "drag",
                "move",
                "scroll",
                "key",
                "text"
            ]
        );
        for tool in &tools[1..] {
            assert_eq!(
                tool["inputSchema"]["properties"]["package"]["enum"],
                json!(["com.a", "com.b"])
            );
        }
    }

    #[test]
    fn fr45_mcp_refuses_an_app_it_was_not_started_for() {
        for tool in ["launch", "tree", "screenshot", "tap", "key", "text"] {
            let why = call(&["com.a"], tool, json!({ "package": "com.other" }));
            assert!(why.contains("--app com.other"), "{tool}: {why}");
        }
        // A named app gets as far as the service.
        let why = call(&["com.a"], "launch", json!({ "package": "com.a" }));
        assert_eq!(why, "no service here");
    }

    #[test]
    fn fr45_mcp_speaks_only_the_versions_it_knows() {
        let version = |asked: &str| {
            let start = ask(
                &["com.a"],
                json!({
                    "id": 1, "method": "initialize",
                    "params": { "protocolVersion": asked },
                }),
            );
            start["result"]["protocolVersion"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(version("2024-11-05"), "2024-11-05");
        assert_eq!(version("2031-01-01"), VERSIONS[0]);
    }

    #[test]
    fn fr45_mcp_without_an_app_says_so() {
        let start = ask(&[], json!({ "id": 1, "method": "initialize" }));
        assert_eq!(start["result"]["instructions"], NO_APPS);
        let list = ask(&[], json!({ "id": 1, "method": "tools/list" }));
        assert_eq!(list["result"]["tools"], json!([]));
        assert_eq!(call(&[], "tasks", json!({})), NO_APPS);
    }
}
