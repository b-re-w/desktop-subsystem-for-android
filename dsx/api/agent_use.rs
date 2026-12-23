//! The local API's side of an AI agent using an app: who may, what it gets, and how its input
//! reaches the app.
//!
//! Every request names an app (or one of its tasks). The service answers only for an app the
//! owner let agents use, and nothing while the owner has stopped them ([`AgentAccess`], kept
//! for each user beside the settings). Each request, done or refused, goes in the record the
//! owner reads.
//!
//! - [`CaptureApp`](types::CaptureApp): the window manager reads the frame the task's window
//!   shows from the task's buffer and gives it here; a frame not known to hold no secure layer
//!   gives a black picture of the same size instead.
//! - [`AgentInput`](types::AgentInput): the gesture's events go to the task straight through the
//!   control channel, each at its time, so the owner's pointer, keyboard and focus are never
//!   touched. The window's title says an agent uses it while the gesture lasts.
//! - [`AgentWatchTree`](types::AgentWatchTree): the task's accessibility tree, as a watch, so
//!   the node IDs stay as long as the agent watches.
//!
//! An agent runs as the same user as the owner's own programs, so the account a request comes from
//! does not say which of the two sent it. Anything that lets agents do more (allowing an app,
//! letting stopped agents go on) therefore asks the owner to confirm it is them, in the host's own
//! check of the person ([`UserGuest::confirm_agents`]); taking an app back and stopping agents ask
//! nobody. A guest whose host has no such check lets no agent in.
//!
//! Stopping agents closes every connection an agent holds open: a gesture under way lifts its
//! fingers and lets go of its keys, and a watch ends.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dsx_protocol::host_api::types::{self, response, ErrorCode};
use dsx_transport::local::Peer;
use dsx_transport::{Closer, Connection, TransportError};
use dsx_window::agent_use::{
    fit, secure_picture, AgentAccess, AgentRecord, AgentUses, CaptureSize, FrameCapture, Gesture,
    Input, MouseButton, Refusal, Space, View,
};
use dsx_window::input::{PointerAction, PointerTool};
use dsx_window::keys::{KeyAction, KeyEvent};
use dsx_window::screenshot::Shot;
use dsx_window::tasks::{Task, TaskRequest, TaskRequestError};

use crate::dispatch::{ApiService, UserGuest};
use crate::service::error;
use crate::settings::{Section, Sections};
use crate::tasks::GuestTaskEvent;

/// The section of a user's settings that holds what the owner allows agents.
pub const SECTION: &str = "agent-access";

/// How long a picture waits for the window manager to read the window's frame. Reading takes
/// one frame at most; a window manager that has gone answers at once.
pub const CAPTURE_WAIT: Duration = Duration::from_secs(5);

/// What the service keeps about agents while it runs.
#[derive(Default)]
pub struct Agents {
    /// The tasks agents use now, for each user.
    uses: Mutex<HashMap<String, AgentUses>>,
    /// The pictures that wait for the window manager, by user and picture.
    captures: Mutex<HashMap<(String, u64), mpsc::Sender<FrameCapture>>>,
    next_capture: AtomicU64,
    /// The connections agents hold open, for each user: stopping agents closes them all.
    open: Mutex<HashMap<String, Vec<(u64, Closer)>>>,
    next_open: AtomicU64,
    /// What the owner allows agents, for a service that keeps no settings.
    memory: Mutex<HashMap<String, AgentAccess>>,
}

/// The answer that refuses an agent's request. Boxed: an answer is large, and most requests are
/// not refused.
type Refused = Box<response::Body>;

/// An agent's connection, held open until it is dropped; then it no longer counts.
struct OpenConnection<'a> {
    agents: &'a Agents,
    user: String,
    id: u64,
}

impl Drop for OpenConnection<'_> {
    fn drop(&mut self) {
        if let Some(open) = self
            .agents
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&self.user)
        {
            open.retain(|(id, _)| *id != self.id);
        }
    }
}

/// An agent's use of a task, which the task's window says while it lasts.
struct InUse<'a, U: ?Sized + UserGuest + 'static> {
    service: &'a ApiService<U>,
    guest: Arc<U>,
    user: String,
    task_id: i32,
}

impl<U: ?Sized + UserGuest + 'static> Drop for InUse<'_, U> {
    fn drop(&mut self) {
        let last = self
            .service
            .agents()
            .uses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(self.user.clone())
            .or_default()
            .end(self.task_id);
        if last {
            self.guest.agent_use(self.task_id, false);
        }
    }
}

/// The task an agent asked for: its ID, its app and its size.
struct Target {
    task: Task,
}

impl Target {
    fn package(&self) -> &str {
        &self.task.package_name
    }

    fn size(&self) -> (u32, u32) {
        let b = &self.task.bounds;
        (
            (b.right - b.left).max(0) as u32,
            (b.bottom - b.top).max(0) as u32,
        )
    }
}

/// The time as the record writes it: "2026-12-23 14:30:22 UTC".
pub fn record_time(now: SystemTime) -> String {
    let secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The app's task an agent names: `task_id` when it is set (it must be the app's when
/// `package` is set too), else the app's focused task, else its newest. Overlay windows are
/// never a target.
fn find_task(tasks: &[Task], package: &str, task_id: i32) -> Result<Task, String> {
    let tasks: Vec<&Task> = tasks.iter().filter(|task| !task.is_overlay()).collect();
    if task_id != 0 {
        return tasks
            .into_iter()
            .find(|task| {
                task.task_id == task_id && (package.is_empty() || task.package_name == package)
            })
            .cloned()
            .ok_or_else(|| {
                format!(
                    "there is no task {task_id}{}",
                    if package.is_empty() {
                        String::new()
                    } else {
                        format!(" of {package}")
                    }
                )
            });
    }
    if package.is_empty() {
        return Err("name an app (its package) or one of its tasks".into());
    }
    let of_app: Vec<&Task> = tasks
        .into_iter()
        .filter(|task| task.package_name == package)
        .collect();
    of_app
        .iter()
        .find(|task| task.focused)
        .or_else(|| of_app.iter().max_by_key(|task| task.task_id))
        .map(|task| (*task).clone())
        .ok_or_else(|| format!("{package} has no open window; dsa launch {package} opens one"))
}

/// The gesture an AgentInput asks for, in its own coordinates.
fn gesture_from_wire(input: &types::AgentInput) -> Result<Gesture, String> {
    use types::agent_input::Gesture as Wire;
    let point = |p: &Option<types::AgentPoint>| {
        p.as_ref()
            .map(|p| (p.x, p.y))
            .ok_or_else(|| "a point is missing".to_string())
    };
    let path = |path: &types::AgentPath| path.points.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>();
    Ok(
        match input.gesture.as_ref().ok_or("the input names no gesture")? {
            Wire::Tap(tap) => Gesture::Tap {
                at: point(&tap.at)?,
                hold_ms: tap.hold_ms,
            },
            Wire::Fingers(fingers) if fingers.paths.len() == 1 => Gesture::Drag {
                path: path(&fingers.paths[0]),
                duration_ms: fingers.duration_ms,
            },
            Wire::Fingers(fingers) => Gesture::Fingers {
                paths: fingers.paths.iter().map(path).collect(),
                duration_ms: fingers.duration_ms,
            },
            Wire::Mouse(mouse) if mouse.click => Gesture::Click {
                at: point(&mouse.at)?,
                button: match mouse.button() {
                    types::AgentButton::Primary => MouseButton::Primary,
                    types::AgentButton::Secondary => MouseButton::Secondary,
                    types::AgentButton::Tertiary => MouseButton::Tertiary,
                },
            },
            Wire::Mouse(mouse) => Gesture::MouseMove {
                to: point(&mouse.at)?,
            },
            Wire::Wheel(wheel) => Gesture::Wheel {
                at: point(&wheel.at)?,
                dx: wheel.dx,
                dy: wheel.dy,
            },
            Wire::Keys(keys) => Gesture::Keys {
                codes: keys.key_codes.clone(),
            },
            Wire::Text(text) => Gesture::Text { text: text.clone() },
        },
    )
}

fn space_from_wire(space: types::AgentSpace) -> Space {
    match space {
        types::AgentSpace::Android => Space::Android,
        types::AgentSpace::Window => Space::Window,
    }
}

fn access_to_wire(access: &AgentAccess, in_use: Vec<i32>) -> response::Body {
    response::Body::AgentAccess(types::AgentAccess {
        allowed: access.allowed.iter().cloned().collect(),
        stopped: access.stopped,
        records: access
            .records
            .iter()
            .map(|record| types::AgentRecord {
                at: record.at.clone(),
                caller: record.caller.clone(),
                package_name: record.package.clone(),
                task_id: record.task_id,
                what: record.what.clone(),
                refused: record.refused.clone(),
            })
            .collect(),
        in_use,
    })
}

fn refused(refusal: Refusal) -> response::Body {
    error(ErrorCode::AgentRefused, refusal.to_string())
}

fn request_error(why: TaskRequestError) -> response::Body {
    match why {
        TaskRequestError::NotRunning(why) => error(ErrorCode::NotRunning, why),
        TaskRequestError::Failed(why) => error(ErrorCode::Unavailable, why),
    }
}

/// `shot` as a PNG.
fn png_of(shot: &Shot) -> Vec<u8> {
    dsx_base::png::encode(
        &dsx_base::png::Rgba {
            width: shot.width,
            height: shot.height,
            pixels: shot.rgba.clone(),
        },
        false,
    )
}

impl<U: ?Sized + UserGuest + 'static> ApiService<U> {
    /// What the owner allows agents, as kept for `user`.
    pub fn agent_access(&self, user: &str) -> AgentAccess {
        match self.settings_store() {
            Some((store, _)) => {
                match store.read_section::<AgentAccess>(Section::User(user, SECTION)) {
                    Ok(access) => access.unwrap_or_default(),
                    Err(why) => {
                        // Unreadable is refused: the owner's choices are never guessed.
                        eprintln!(
                            "local API: what {user} allows AI agents could not be read ({why}); \
                         agents are stopped until it is set again"
                        );
                        AgentAccess {
                            stopped: true,
                            ..AgentAccess::default()
                        }
                    }
                }
            }
            None => self
                .agents()
                .memory
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(user)
                .cloned()
                .unwrap_or_default(),
        }
    }

    /// Changes what `user` allows agents with `change`, and returns it as kept.
    fn change_agent_access(
        &self,
        user: &str,
        change: &mut dyn FnMut(&mut AgentAccess),
    ) -> Result<AgentAccess, String> {
        match self.settings_store() {
            Some((store, _)) => {
                let mut kept = AgentAccess::default();
                store.change_section(Section::User(user, SECTION), &mut |stored| {
                    let mut access: AgentAccess = match stored {
                        Some(stored) => stored.parse()?,
                        None => AgentAccess::default(),
                    };
                    change(&mut access);
                    kept = access.clone();
                    Ok(Some(crate::settings::section_text(&access)))
                })?;
                Ok(kept)
            }
            None => {
                let mut memory = self
                    .agents()
                    .memory
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let access = memory.entry(user.to_string()).or_default();
                change(access);
                Ok(access.clone())
            }
        }
    }

    /// Keeps what an agent did, or why it was refused, in the owner's record.
    fn record_agent(&self, peer: &Peer, package: &str, task_id: i32, what: &str, refused: &str) {
        let record = AgentRecord {
            at: record_time(SystemTime::now()),
            caller: peer.user.clone(),
            package: package.to_string(),
            task_id,
            what: what.to_string(),
            refused: refused.to_string(),
        };
        eprintln!(
            "local API: an AI agent of {} {} {what} in task {task_id} of {package}{}",
            peer.user,
            if refused.is_empty() {
                "did"
            } else {
                "was refused"
            },
            if refused.is_empty() {
                String::new()
            } else {
                format!(": {refused}")
            }
        );
        if let Err(why) =
            self.change_agent_access(&peer.user, &mut |access| access.record(record.clone()))
        {
            eprintln!("local API: the record of AI agents could not be kept ({why})");
        }
    }

    /// The caller's guest and the task an agent names, once the owner allows the app; or the
    /// answer that refuses it, which is recorded.
    fn agent_target(
        &self,
        peer: &Peer,
        package: &str,
        task_id: i32,
        what: &str,
    ) -> Result<(Arc<U>, Target), Refused> {
        let guest = self
            .guests()
            .guest(&peer.user)
            .map_err(|why| Box::new(error(ErrorCode::Unavailable, why)))?;
        let tasks: Vec<Task> = guest
            .watch_tasks()
            .map(|watch| watch.current)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|event| match event {
                GuestTaskEvent::Updated(task) => Some(task),
                _ => None,
            })
            .collect();
        let task = match find_task(&tasks, package, task_id) {
            Ok(task) => task,
            Err(why) => {
                let code = if guest.state().running() {
                    ErrorCode::NoWindow
                } else {
                    ErrorCode::NotRunning
                };
                return Err(error(code, why).into());
            }
        };
        if let Err(refusal) = self.agent_access(&peer.user).permits(&task.package_name) {
            self.record_agent(
                peer,
                &task.package_name,
                task.task_id,
                what,
                &refusal.to_string(),
            );
            return Err(refused(refusal).into());
        }
        Ok((guest, Target { task }))
    }

    /// Marks `task_id` as in an agent's use until the returned guard is dropped.
    fn agent_in_use(&self, guest: &Arc<U>, user: &str, task_id: i32) -> InUse<'_, U> {
        let first = self
            .agents()
            .uses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(user.to_string())
            .or_default()
            .begin(task_id);
        if first {
            guest.agent_use(task_id, true);
        }
        InUse {
            service: self,
            guest: Arc::clone(guest),
            user: user.to_string(),
            task_id,
        }
    }

    /// Holds `connection` among the agent's open connections, so stopping agents closes it.
    fn hold_open(&self, user: &str, connection: &dyn Connection) -> Option<OpenConnection<'_>> {
        let closer = connection.closer().ok()?;
        let id = self.agents().next_open.fetch_add(1, Ordering::SeqCst);
        self.agents()
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(user.to_string())
            .or_default()
            .push((id, closer));
        Some(OpenConnection {
            agents: self.agents(),
            user: user.to_string(),
            id,
        })
    }

    /// Has the owner confirm it is them before agents may use `package`, or, with `None`, before
    /// the stopped agents go on. Blocks until the owner answered, or did not in time.
    fn owner_lets_agents(&self, peer: &Peer, package: Option<&str>) -> Result<(), Refused> {
        let guest = self
            .guests()
            .guest(&peer.user)
            .map_err(|why| Box::new(error(ErrorCode::Unavailable, why)))?;
        let what = package.map_or_else(
            || "letting AI agents work again".to_string(),
            |package| format!("letting AI agents use {package}"),
        );
        match guest.confirm_agents(package) {
            Ok(owner) => {
                eprintln!("local API: {owner} confirmed {what}");
                Ok(())
            }
            Err(why) => {
                eprintln!("local API: {} asked for {what}, refused: {why}", peer.user);
                Err(error(
                    ErrorCode::NotAllowed,
                    format!("{what} needs this computer's owner to confirm it: {why}"),
                )
                .into())
            }
        }
    }

    /// Answers AgentLaunchApp.
    pub(crate) fn agent_launch_app(
        &self,
        peer: &Peer,
        launch: &types::AgentLaunchApp,
    ) -> response::Body {
        let package = &launch.package_name;
        let what = "opened the app";
        if let Err(refusal) = self.agent_access(&peer.user).permits(package) {
            self.record_agent(peer, package, 0, what, &refusal.to_string());
            return refused(refusal);
        }
        let guest = match self.guests().guest(&peer.user) {
            Ok(guest) => guest,
            Err(why) => return error(ErrorCode::Unavailable, why),
        };
        match guest.request(TaskRequest::Launch {
            package_name: package.clone(),
        }) {
            Ok(()) => {
                self.record_agent(peer, package, 0, what, "");
                response::Body::Done(types::Done {})
            }
            Err(why) => request_error(why),
        }
    }

    /// Answers GetAgentAccess, SetAgentAccess and StopAgents.
    pub(crate) fn serve_agent_access(
        &self,
        peer: &Peer,
        body: &types::request::Body,
    ) -> response::Body {
        use types::request::Body as Req;
        let changed = match body {
            Req::GetAgentAccess(_) => Ok(self.agent_access(&peer.user)),
            Req::SetAgentAccess(set) => {
                if set.package_name.is_empty() {
                    return error(
                        ErrorCode::InvalidSetting,
                        "name the app (its package)".into(),
                    );
                }
                let package = set.package_name.clone();
                let allowed = set.allowed;
                if allowed && !self.agent_access(&peer.user).allowed.contains(&package) {
                    if let Err(refused) = self.owner_lets_agents(peer, Some(&package)) {
                        return *refused;
                    }
                }
                eprintln!(
                    "local API: {} {} AI agents {package}",
                    peer.user,
                    if allowed { "lets" } else { "no longer lets" }
                );
                self.change_agent_access(&peer.user, &mut |access| {
                    access.set_allowed(&package, allowed);
                })
            }
            Req::StopAgents(stop) => {
                let stopped = stop.stopped;
                if !stopped && self.agent_access(&peer.user).stopped {
                    if let Err(refused) = self.owner_lets_agents(peer, None) {
                        return *refused;
                    }
                }
                let changed = self.change_agent_access(&peer.user, &mut |access| {
                    access.stopped = stopped;
                });
                if stopped && changed.is_ok() {
                    eprintln!("local API: {} stopped every AI agent", peer.user);
                    self.close_agent_connections(&peer.user);
                }
                changed
            }
            _ => {
                return error(
                    ErrorCode::UnknownRequest,
                    "not an agent access request".into(),
                )
            }
        };
        // An app no longer allowed ends the watches and gestures that use it.
        if let Req::SetAgentAccess(types::SetAgentAccess { allowed: false, .. }) = body {
            self.close_agent_connections(&peer.user);
        }
        match changed {
            Ok(access) => {
                let in_use = self
                    .agents()
                    .uses
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&peer.user)
                    .map(AgentUses::tasks)
                    .unwrap_or_default();
                access_to_wire(&access, in_use)
            }
            Err(why) => error(ErrorCode::Unavailable, why),
        }
    }

    /// Closes every connection `user`'s agents hold open.
    fn close_agent_connections(&self, user: &str) {
        let open = self
            .agents()
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(user)
            .unwrap_or_default();
        for (_, closer) in open {
            closer.close();
        }
    }

    /// Answers AnswerCaptureFrame: the window manager gives the frame a window showed to the
    /// picture that waits for it.
    pub(crate) fn answer_capture_frame(
        &self,
        peer: &Peer,
        answer: types::AnswerCaptureFrame,
    ) -> response::Body {
        let waiting = self
            .agents()
            .captures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(peer.user.clone(), answer.capture_id));
        if let Some(waiting) = waiting {
            // The scale comes as a number; the window keeps it as a ratio of whole pixels.
            let scale = ((answer.scale.max(0.0) * 1000.0).round() as u32, 1000);
            let _ = waiting.send(FrameCapture {
                capture_id: answer.capture_id,
                png: answer.png,
                width: answer.width,
                height: answer.height,
                scale,
                no_secure_layer: answer.no_secure_layer,
                no_window: answer.no_window,
                error: answer.error,
            });
        }
        response::Body::Done(types::Done {})
    }

    /// Answers CaptureApp.
    pub(crate) fn capture_app(&self, peer: &Peer, capture: &types::CaptureApp) -> response::Body {
        let size = match capture.size() {
            types::CaptureSize::Android => CaptureSize::Android,
            types::CaptureSize::Window => CaptureSize::Window,
        };
        let (guest, target) = match self.agent_target(
            peer,
            &capture.package_name,
            capture.task_id,
            "took a picture",
        ) {
            Ok(found) => found,
            Err(body) => return *body,
        };
        let task_id = target.task.task_id;
        let _in_use = self.agent_in_use(&guest, &peer.user, task_id);
        let frame = match self.ask_window(&guest, &peer.user, &target, false) {
            Ok(frame) => frame,
            Err(body) => return *body,
        };
        // The guest's rule: a secure screen never shows in a screenshot. The frame itself says
        // it holds none; one that says nothing came without its pixels.
        let secure = !frame.no_secure_layer;
        let shot = if secure {
            secure_picture(frame.width, frame.height)
        } else {
            match dsx_base::png::decode(&frame.png) {
                Ok(image) => Shot {
                    width: image.width,
                    height: image.height,
                    rgba: image.pixels,
                },
                Err(why) => {
                    return error(
                        ErrorCode::Unavailable,
                        format!("the window manager's picture could not be read: {why}"),
                    )
                }
            }
        };
        let view = View::new(shot.width, shot.height, frame.scale);
        let shot = fit(shot, size, &view);
        self.record_agent(
            peer,
            target.package(),
            task_id,
            if secure {
                "took a picture (black: a secure screen)"
            } else {
                "took a picture"
            },
            "",
        );
        response::Body::AppCapture(types::AppCapture {
            task_id,
            package_name: target.package().to_string(),
            png: png_of(&shot),
            width: shot.width,
            height: shot.height,
            size: capture.size,
            android_width: view.width,
            android_height: view.height,
            scale: view.scale,
            secure,
        })
    }

    /// Asks the window manager for the frame `target`'s window shows (`scale_only`: only the
    /// scale it shows the task at) and waits for its answer.
    fn ask_window(
        &self,
        guest: &Arc<U>,
        user: &str,
        target: &Target,
        scale_only: bool,
    ) -> Result<FrameCapture, Refused> {
        let task_id = target.task.task_id;
        let capture_id = self.agents().next_capture.fetch_add(1, Ordering::SeqCst) + 1;
        let key = (user.to_string(), capture_id);
        let (tx, rx) = mpsc::channel();
        self.agents()
            .captures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), tx);
        let forget = || {
            self.agents()
                .captures
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        };
        match guest.capture_frame(task_id, capture_id, scale_only) {
            Ok(true) => {}
            Ok(false) => {
                forget();
                return Err(error(
                    ErrorCode::NoWindow,
                    format!("task {task_id} has just ended"),
                )
                .into());
            }
            Err(why) => {
                forget();
                return Err(request_error(why).into());
            }
        }
        let frame = match rx.recv_timeout(CAPTURE_WAIT) {
            Ok(frame) => frame,
            Err(_) => {
                forget();
                return Err(error(
                    ErrorCode::NoWindow,
                    format!(
                        "no window manager of yours answered for the window of task {task_id}; \
                         sign in to your desktop"
                    ),
                )
                .into());
            }
        };
        if frame.no_window {
            return Err(error(
                ErrorCode::NoWindow,
                format!(
                    "the window manager shows no window for task {task_id}; dsa launch {} opens \
                     one",
                    target.package()
                ),
            )
            .into());
        }
        if !frame.error.is_empty() {
            return Err(error(ErrorCode::Unavailable, frame.error).into());
        }
        Ok(frame)
    }

    /// How `target`'s two coordinate systems map: its size in the guest's pixels, and the
    /// scale its window shows it at, which the window manager gives.
    fn view_of(&self, guest: &Arc<U>, user: &str, target: &Target) -> Result<View, Refused> {
        let frame = self.ask_window(guest, user, target, true)?;
        let (width, height) = target.size();
        Ok(View {
            width,
            height,
            scale: frame.scale_factor(),
        })
    }

    /// Answers AgentInput: checks the gesture, then sends its events at their times, waiting on
    /// `connection` in between so a caller that goes away, or the owner stopping agents, ends
    /// the gesture at once with its fingers lifted and its keys released.
    pub(crate) fn agent_input(
        &self,
        connection: &mut dyn Connection,
        peer: &Peer,
        input: &types::AgentInput,
    ) -> response::Body {
        let gesture = match gesture_from_wire(input) {
            Ok(gesture) => gesture,
            Err(why) => return error(ErrorCode::InvalidSetting, why),
        };
        let what = gesture.describe();
        let (guest, target) =
            match self.agent_target(peer, &input.package_name, input.task_id, &what) {
                Ok(found) => found,
                Err(body) => return *body,
            };
        let task_id = target.task.task_id;
        let space = space_from_wire(input.space());
        let view = match space {
            // Only window pixels need the window's scale.
            Space::Window => match self.view_of(&guest, &peer.user, &target) {
                Ok(view) => view,
                Err(body) => return *body,
            },
            Space::Android => {
                let (width, height) = target.size();
                View {
                    width,
                    height,
                    scale: 1.0,
                }
            }
        };
        if let Err(why) = gesture.check(space, &view) {
            return error(ErrorCode::InvalidSetting, why);
        }
        let _in_use = self.agent_in_use(&guest, &peer.user, task_id);
        let _open = self.hold_open(&peer.user, connection);
        let started = Instant::now();
        let clock_ms = host_clock_ms();
        let steps = gesture.steps(task_id, space, &view, clock_ms);
        let mut down: Vec<Input> = Vec::new();
        for step in &steps {
            let due = started + Duration::from_millis(u64::from(step.at_ms));
            let left = due.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                // The wait for the step's time is the gesture's own pacing; the connection
                // ends it early when the caller goes away or the owner stops agents.
                match connection.recv(Some(left)) {
                    Err(TransportError::Timeout) => {}
                    _ => {
                        release(&*guest, &down);
                        self.record_agent(
                            peer,
                            target.package(),
                            task_id,
                            &what,
                            "ended before it was done",
                        );
                        return error(
                            ErrorCode::AgentRefused,
                            "the gesture was ended before it was done".into(),
                        );
                    }
                }
            }
            let sent = match &step.input {
                Input::Pointer(event) => guest.pointer(event),
                Input::Key(event) => guest.key(event),
                Input::Text(event) => guest.ime(event),
            };
            if let Err(why) = sent {
                release(&*guest, &down);
                return request_error(why);
            }
            track_down(&mut down, &step.input);
        }
        self.record_agent(peer, target.package(), task_id, &what, "");
        response::Body::Done(types::Done {})
    }

    /// The answer to AgentWatchTree, once the owner allows the app: the task and how its
    /// coordinates map. The guard keeps the window marked and the connection held open while the
    /// watch lasts.
    pub(crate) fn agent_watch_target(
        &self,
        connection: &dyn Connection,
        peer: &Peer,
        watch: &types::AgentWatchTree,
    ) -> Result<(i32, response::Body, impl Drop + '_), Refused> {
        let (guest, target) =
            self.agent_target(peer, &watch.package_name, watch.task_id, "read the tree")?;
        let task_id = target.task.task_id;
        let view = self.view_of(&guest, &peer.user, &target)?;
        let answer = response::Body::AgentTreeAnswer(types::AgentTreeAnswer {
            task_id,
            package_name: target.package().to_string(),
            android_width: view.width,
            android_height: view.height,
            scale: view.scale,
        });
        self.record_agent(
            peer,
            target.package(),
            task_id,
            "began reading the tree",
            "",
        );
        let in_use = self.agent_in_use(&guest, &peer.user, task_id);
        let open = self.hold_open(&peer.user, connection);
        Ok((
            task_id,
            answer,
            TreeGuard {
                _in_use: in_use,
                _open: open,
            },
        ))
    }

    /// Serves AgentWatchTree: once the owner allows the app, the task's accessibility tree as
    /// a watch, as WatchAccessibility gives it, with each action the agent sends checked and
    /// recorded first. The window says an agent uses it while the watch lasts, and stopping
    /// agents ends the watch.
    pub(crate) fn agent_watch_tree(
        &self,
        mut connection: Box<dyn Connection>,
        peer: &Peer,
        id: u64,
        watch: &types::AgentWatchTree,
    ) {
        let (task_id, answer, guard) = match self.agent_watch_target(&*connection, peer, watch) {
            Ok(found) => found,
            Err(body) => {
                let _ = dsx_protocol::host_api::send(
                    &mut *connection,
                    types::envelope::Body::Response(types::Response {
                        id,
                        body: Some(*body),
                    }),
                );
                return;
            }
        };
        let package = match &answer {
            response::Body::AgentTreeAnswer(answer) => answer.package_name.clone(),
            _ => String::new(),
        };
        let gate = |action: &dsx_window::accessibility::ActionRequest| {
            if self.agent_tree_action(peer, task_id, &package, action) {
                Ok(())
            } else {
                Err(self
                    .agent_access(&peer.user)
                    .permits(&package)
                    .err()
                    .map_or_else(String::new, |refusal| refusal.to_string()))
            }
        };
        self.watch_accessibility(
            connection,
            peer,
            id,
            dsx_window::accessibility::AccessibilityTarget::Task(task_id),
            Some((answer, &gate)),
        );
        drop(guard);
        self.record_agent(peer, &package, task_id, "stopped reading the tree", "");
    }

    /// Records an action an agent sends on its watch of a task's tree. False when the owner
    /// stopped agents or no longer allows the app, so the action is not sent.
    pub(crate) fn agent_tree_action(
        &self,
        peer: &Peer,
        task_id: i32,
        package: &str,
        action: &dsx_window::accessibility::ActionRequest,
    ) -> bool {
        let what = format!("{:?} on node {}", action.action, action.node_id);
        match self.agent_access(&peer.user).permits(package) {
            Ok(()) => {
                self.record_agent(peer, package, task_id, &what, "");
                true
            }
            Err(refusal) => {
                self.record_agent(peer, package, task_id, &what, &refusal.to_string());
                false
            }
        }
    }
}

/// What a watch of a task's tree by an agent holds while it lasts.
struct TreeGuard<'a, U: ?Sized + UserGuest + 'static> {
    _in_use: InUse<'a, U>,
    _open: Option<OpenConnection<'a>>,
}

impl<U: ?Sized + UserGuest + 'static> Drop for TreeGuard<'_, U> {
    fn drop(&mut self) {}
}

/// Remembers which fingers, buttons and keys `input` leaves down, so an ended gesture lets go
/// of them.
fn track_down(down: &mut Vec<Input>, input: &Input) {
    match input {
        Input::Pointer(event) => match event.action {
            PointerAction::Down => down.push(input.clone()),
            PointerAction::Up | PointerAction::Cancel => down.retain(|held| {
                !matches!(held, Input::Pointer(held) if held.pointer_id == event.pointer_id && held.tool == event.tool)
            }),
            _ => {}
        },
        Input::Key(event) => match event.action {
            KeyAction::Down => down.push(input.clone()),
            KeyAction::Up => down.retain(|held| {
                !matches!(held, Input::Key(held) if held.key_code == event.key_code)
            }),
        },
        Input::Text(_) => {}
    }
}

/// Lets go of what an ended gesture held down: fingers are canceled, mouse buttons and keys
/// come up.
fn release<U: ?Sized + UserGuest>(guest: &U, down: &[Input]) {
    for held in down.iter().rev() {
        match held {
            Input::Pointer(event) => {
                let mut up = *event;
                up.action = if event.tool == PointerTool::Touch {
                    PointerAction::Cancel
                } else {
                    PointerAction::Up
                };
                up.buttons = 0;
                up.pressure = 0.0;
                let _ = guest.pointer(&up);
            }
            Input::Key(event) => {
                let _ = guest.key(&KeyEvent {
                    action: KeyAction::Up,
                    canceled: true,
                    ..*event
                });
            }
            Input::Text(_) => {}
        }
    }
}

/// The host's clock in milliseconds, which wraps, for the key events of a gesture.
fn host_clock_ms() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsx_window::input::PointerEvent;
    use dsx_window::tasks::Bounds;

    fn task(task_id: i32, package: &str, focused: bool) -> Task {
        Task {
            task_id,
            package_name: package.into(),
            focused,
            bounds: Bounds {
                left: 0,
                top: 0,
                right: 100,
                bottom: 200,
            },
            ..Task::default()
        }
    }

    #[test]
    fn fr45_the_record_time_is_utc() {
        let at = UNIX_EPOCH + Duration::from_secs(1_798_036_222);
        assert_eq!(record_time(at), "2026-12-23 14:30:22 UTC");
        assert_eq!(record_time(UNIX_EPOCH), "1970-01-01 00:00:00 UTC");
    }

    #[test]
    fn fr45_an_app_is_found_by_its_focused_task_then_its_newest() {
        let tasks = [task(3, "a", false), task(5, "a", false), task(4, "b", true)];
        assert_eq!(find_task(&tasks, "a", 0).unwrap().task_id, 5);
        let tasks = [task(3, "a", true), task(5, "a", false)];
        assert_eq!(find_task(&tasks, "a", 0).unwrap().task_id, 3);
        assert_eq!(find_task(&tasks, "", 5).unwrap().task_id, 5);
        assert!(find_task(&tasks, "b", 5).is_err());
        assert!(find_task(&tasks, "c", 0).is_err());
        assert!(find_task(&tasks, "", 0).is_err());
    }

    #[test]
    fn fr45_an_ended_gesture_lets_go_of_what_it_held() {
        let mut down = Vec::new();
        let finger = |action, id| {
            let mut e = PointerEvent::new(1, action, PointerTool::Touch, (1.0, 1.0));
            e.pointer_id = id;
            Input::Pointer(e)
        };
        track_down(&mut down, &finger(PointerAction::Down, 0));
        track_down(&mut down, &finger(PointerAction::Down, 1));
        track_down(&mut down, &finger(PointerAction::Up, 0));
        assert_eq!(down.len(), 1);
        let Input::Pointer(held) = &down[0] else {
            panic!()
        };
        assert_eq!(held.pointer_id, 1);
    }
}
