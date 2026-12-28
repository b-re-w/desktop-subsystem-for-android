//! What the caller's guest is doing, as the local API tells it: its state, why it last
//! stopped, what keeps it from being ready, and where an update of the subsystem itself
//! stands. The requests that read and change the state, and the watch that follows it.
//!
//! A client that watches the status ([`Client::watch_status`]) gets the state as it is when
//! the watch begins, then every change, and a word each time settings are saved, until the
//! connection ends. Nothing asks on a timer: the service sends each change as it happens.
//!
//! The words a status says name the subsystem and its guest through the [`Subsystem`] the
//! client is made for.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dsx_process::getting::{Away, Getting};
use dsx_process::session::SessionState;
use dsx_protocol::host_api::decode;
use dsx_protocol::host_api::types::{self, envelope::Body, request, response, Envelope, ErrorCode};
use dsx_transport::{Closer, Connection, Connector, TransportError};

use crate::client::{
    stream_closer, stream_sender, wait_limit, Client, ClientError, StreamSender, Subsystem,
    UNTIL_CLOSED,
};

/// How far an update of the subsystem itself has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProgramPhase {
    /// The new version's setup file is being downloaded.
    Downloading,
    /// Every user's guest is being stopped so setup can run.
    StoppingGuest,
    /// Setup is installing the new version; it stops the service and starts the new one.
    Installing,
    /// Setup has installed the new version and the service is restarting into it.
    Restarting,
    /// The service is the version an update has just installed.
    Applied,
    /// The update failed and the version before it is still installed.
    Failed,
}

impl ProgramPhase {
    /// Whether the update is still under way, so the user should leave the subsystem alone.
    pub fn in_progress(self) -> bool {
        !matches!(self, ProgramPhase::Applied | ProgramPhase::Failed)
    }

    pub fn to_wire(self) -> types::ProgramUpdatePhase {
        match self {
            ProgramPhase::Downloading => types::ProgramUpdatePhase::Downloading,
            ProgramPhase::StoppingGuest => types::ProgramUpdatePhase::StoppingAndroid,
            ProgramPhase::Installing => types::ProgramUpdatePhase::Installing,
            ProgramPhase::Restarting => types::ProgramUpdatePhase::Restarting,
            ProgramPhase::Applied => types::ProgramUpdatePhase::Applied,
            ProgramPhase::Failed => types::ProgramUpdatePhase::Failed,
        }
    }

    pub fn from_wire(phase: i32) -> Option<ProgramPhase> {
        Some(match types::ProgramUpdatePhase::try_from(phase).ok()? {
            types::ProgramUpdatePhase::Downloading => ProgramPhase::Downloading,
            types::ProgramUpdatePhase::StoppingAndroid => ProgramPhase::StoppingGuest,
            types::ProgramUpdatePhase::Installing => ProgramPhase::Installing,
            types::ProgramUpdatePhase::Restarting => ProgramPhase::Restarting,
            types::ProgramUpdatePhase::Applied => ProgramPhase::Applied,
            types::ProgramUpdatePhase::Failed => ProgramPhase::Failed,
            types::ProgramUpdatePhase::Unspecified => return None,
        })
    }
}

/// Where an update of the subsystem `S` itself stands.
pub struct ProgramProgress<S> {
    pub phase: ProgramPhase,
    /// The version being installed, or the one installed or that failed.
    pub version: String,
    names: PhantomData<fn() -> S>,
}

impl<S> ProgramProgress<S> {
    pub fn new(phase: ProgramPhase, version: impl Into<String>) -> ProgramProgress<S> {
        ProgramProgress {
            phase,
            version: version.into(),
            names: PhantomData,
        }
    }

    pub fn to_wire(&self) -> types::ProgramUpdateProgress {
        types::ProgramUpdateProgress {
            phase: self.phase.to_wire() as i32,
            version: self.version.clone(),
        }
    }

    pub fn from_wire(progress: &types::ProgramUpdateProgress) -> Option<ProgramProgress<S>> {
        Some(ProgramProgress::new(
            ProgramPhase::from_wire(progress.phase)?,
            progress.version.clone(),
        ))
    }
}

// By hand rather than derived: a derive would ask the same of `S`, which only names the
// subsystem and is never made.
impl<S> fmt::Debug for ProgramProgress<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProgramProgress")
            .field("phase", &self.phase)
            .field("version", &self.version)
            .finish()
    }
}

impl<S> Clone for ProgramProgress<S> {
    fn clone(&self) -> ProgramProgress<S> {
        ProgramProgress::new(self.phase, self.version.clone())
    }
}

impl<S> PartialEq for ProgramProgress<S> {
    fn eq(&self, other: &ProgramProgress<S>) -> bool {
        self.phase == other.phase && self.version == other.version
    }
}

impl<S> Eq for ProgramProgress<S> {}

impl<S> Hash for ProgramProgress<S> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.phase.hash(state);
        self.version.hash(state);
    }
}

impl<S: Subsystem> fmt::Display for ProgramProgress<S> {
    /// What the update is doing, in words for the user.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let version = &self.version;
        let short = S::IDENTITY.short;
        let guest = S::IDENTITY.guest;
        match self.phase {
            ProgramPhase::Downloading => write!(f, "downloading {short} {version}"),
            ProgramPhase::StoppingGuest => write!(
                f,
                "stopping {guest} to install {short} {version}; do not close {short} or start \
                 {guest} apps until the update is done"
            ),
            ProgramPhase::Installing => write!(
                f,
                "installing {short} {version}; do not close {short} or start {guest} apps until \
                 the update is done"
            ),
            ProgramPhase::Restarting => write!(
                f,
                "{short} is restarting to finish the update to {version}; do not close {short} \
                 or start {guest} apps until it is done"
            ),
            ProgramPhase::Applied => write!(f, "updated to {short} {version}"),
            ProgramPhase::Failed => write!(f, "updating to {short} {version} failed"),
        }
    }
}

/// `state` as the local API carries it.
pub fn state_to_wire(state: SessionState) -> types::SessionState {
    match state {
        SessionState::Stopped => types::SessionState::Stopped,
        SessionState::Starting => types::SessionState::Starting,
        SessionState::Active => types::SessionState::Active,
        SessionState::Dozing => types::SessionState::Dozing,
        SessionState::Frozen => types::SessionState::Frozen,
        SessionState::Stopping => types::SessionState::Stopping,
        SessionState::Stalled => types::SessionState::Stalled,
    }
}

/// The state the local API's `state` carries; `None` for one this client does not know.
pub fn state_from_wire(state: i32) -> Option<SessionState> {
    match types::SessionState::try_from(state).ok()? {
        types::SessionState::Unspecified => None,
        types::SessionState::Stopped => Some(SessionState::Stopped),
        types::SessionState::Starting => Some(SessionState::Starting),
        types::SessionState::Active => Some(SessionState::Active),
        types::SessionState::Dozing => Some(SessionState::Dozing),
        types::SessionState::Frozen => Some(SessionState::Frozen),
        types::SessionState::Stopping => Some(SessionState::Stopping),
        types::SessionState::Stalled => Some(SessionState::Stalled),
    }
}

/// `getting` as the local API carries it.
pub fn getting_to_wire(getting: Getting) -> types::SystemComing {
    let waits_for = match getting.away {
        None => types::SystemComingWait::Unspecified,
        Some(Away::Connection) => types::SystemComingWait::Connection,
        Some(Away::Server) => types::SystemComingWait::Server,
        Some(Away::Room) => types::SystemComingWait::Room,
    };
    types::SystemComing {
        bytes_left: getting.left.unwrap_or_default(),
        seconds_left: getting.seconds.unwrap_or_default(),
        waits_for: waits_for as i32,
    }
}

fn getting_from_wire(coming: types::SystemComing) -> Getting {
    let away = match types::SystemComingWait::try_from(coming.waits_for) {
        Ok(types::SystemComingWait::Connection) => Some(Away::Connection),
        Ok(types::SystemComingWait::Server) => Some(Away::Server),
        Ok(types::SystemComingWait::Room) => Some(Away::Room),
        Ok(types::SystemComingWait::Unspecified) | Err(_) => None,
    };
    Getting {
        left: Some(coming.bytes_left).filter(|bytes| *bytes > 0),
        seconds: Some(coming.seconds_left).filter(|seconds| *seconds > 0),
        away,
    }
}

/// The caller's guest as the service reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status<S> {
    pub state: SessionState,
    pub last_reason: Option<String>,
    /// News about the guest's image, such as an update waiting for the next start.
    pub update_notice: Option<String>,
    /// What keeps it from being ready, and what to do, while something does.
    pub problem: Option<String>,
    /// What of its system is still on its way to this computer, while its start waits for that.
    pub getting: Option<Getting>,
    /// Where an update of the subsystem itself stands, when one is under way or has just ended.
    pub program_update: Option<ProgramProgress<S>>,
}

/// The caller's guest as a watch of the status reports it ([`Client::watch_status`]): what
/// [`Status`] says, and the runtime ID of its VM while one that has an ID runs. Whether the guest
/// runs is what `state` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusNow<S> {
    pub state: SessionState,
    pub last_reason: Option<String>,
    pub vm_id: Option<String>,
    /// News about the guest's image, as [`Status::update_notice`].
    pub update_notice: Option<String>,
    /// What keeps it from being ready, as [`Status::problem`].
    pub problem: Option<String>,
    /// What of its system is still on its way, as [`Status::getting`].
    pub getting: Option<Getting>,
    /// Where an update of the subsystem stands, as [`Status::program_update`].
    pub program_update: Option<ProgramProgress<S>>,
}

impl<S> StatusNow<S> {
    /// The status as [`Client::status`] gives it.
    pub fn status(&self) -> Status<S> {
        Status {
            state: self.state,
            last_reason: self.last_reason.clone(),
            update_notice: self.update_notice.clone(),
            problem: self.problem.clone(),
            getting: self.getting,
            program_update: self.program_update.clone(),
        }
    }

    pub fn to_wire(&self) -> types::StatusChange {
        types::StatusChange {
            state: state_to_wire(self.state) as i32,
            last_reason: self.last_reason.clone().unwrap_or_default(),
            vm_id: self.vm_id.clone().unwrap_or_default(),
            update_notice: self.update_notice.clone().unwrap_or_default(),
            problem: self.problem.clone().unwrap_or_default(),
            coming: self.getting.map(getting_to_wire),
            program_update: self.program_update.as_ref().map(ProgramProgress::to_wire),
        }
    }

    pub fn from_wire(change: types::StatusChange) -> Result<StatusNow<S>, ClientError<S>> {
        Ok(StatusNow {
            state: state_from_wire(change.state).ok_or_else(|| {
                ClientError::Malformed(format!("unknown session state {}", change.state))
            })?,
            last_reason: Some(change.last_reason).filter(|reason| !reason.is_empty()),
            vm_id: Some(change.vm_id).filter(|id| !id.is_empty()),
            update_notice: Some(change.update_notice).filter(|notice| !notice.is_empty()),
            problem: Some(change.problem).filter(|problem| !problem.is_empty()),
            getting: change.coming.map(getting_from_wire),
            program_update: change
                .program_update
                .as_ref()
                .and_then(ProgramProgress::from_wire),
        })
    }
}

/// What a watch of the status says ([`StatusStream::next`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusNews<S> {
    /// The caller's guest as it is now: the first one when the watch begins, then one for
    /// each change.
    Status(StatusNow<S>),
    /// Settings the caller follows were saved, or something the guest reports with them
    /// changed; it reads the ones it uses again.
    SettingsChanged,
    /// What the service answers about the guest's versions changed; it asks again.
    VersionsChanged,
}

/// Lets the user give up an app that waits for its guest to start ([`Client::ensure_running_for_app`]), from any
/// thread.
#[derive(Clone, Default)]
pub struct GiveUp(Arc<Mutex<Given>>);

#[derive(Default)]
struct Given {
    is_given: bool,
    /// Tells the service, once it can be told.
    tell: Option<Box<dyn FnMut() + Send>>,
}

impl GiveUp {
    fn lock(&self) -> std::sync::MutexGuard<'_, Given> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The user gives it up. Whoever waits hears that the watch ended.
    pub fn give_up(&self) {
        let mut given = self.lock();
        given.is_given = true;
        if let Some(mut tell) = given.tell.take() {
            tell();
        }
    }

    /// Whether they did, so that nothing went wrong when the app does not open.
    pub fn is_given(&self) -> bool {
        self.lock().is_given
    }

    fn tell_with(&self, mut tell: impl FnMut() + Send + 'static) {
        let mut given = self.lock();
        match given.is_given {
            true => tell(),
            false => given.tell = Some(Box::new(tell)),
        }
    }
}

impl<S> Client<S> {
    /// The state of the caller's guest.
    pub fn status(&mut self) -> Result<Status<S>, ClientError<S>> {
        self.call(request::Body::GetStatus(types::GetStatus {}))
    }

    /// Asks for the caller's guest to start. Returns the state right after the request.
    pub fn start(&mut self) -> Result<Status<S>, ClientError<S>> {
        self.start_for(false)
    }

    /// As [`Client::start`], for an app that the caller opens and waits for
    /// ([`Client::ensure_running_for_app`]).
    pub fn start_for_app(&mut self) -> Result<Status<S>, ClientError<S>> {
        self.start_for(true)
    }

    fn start_for(&mut self, for_an_app: bool) -> Result<Status<S>, ClientError<S>> {
        self.call(request::Body::StartSession(types::StartSession {
            for_an_app,
        }))
    }

    /// Asks for the caller's guest to stop. Returns the state right after the request.
    pub fn stop(&mut self) -> Result<Status<S>, ClientError<S>> {
        self.call(request::Body::StopSession(types::StopSession {}))
    }

    /// Freezes the caller's guest until a task window is shown again. Returns the state
    /// right after the request.
    pub fn freeze(&mut self) -> Result<Status<S>, ClientError<S>> {
        self.call(request::Body::FreezeSession(types::FreezeSession {}))
    }

    /// Watches the state of the caller's guest, why it last stopped and its VM, and the
    /// saves of settings. The first [`StatusStream::next`] gives the state as it is; each later
    /// one waits for a change. The connection carries nothing else from here on, so the client
    /// is used up.
    pub fn watch_status(self) -> Result<StatusStream<S>, ClientError<S>> {
        self.watch_status_as(false)
    }

    /// As [`Client::watch_status`], for one that waits for the guest to start.
    pub fn watch_start(self) -> Result<StatusStream<S>, ClientError<S>> {
        self.watch_status_as(true)
    }

    fn watch_status_as(mut self, awaits_start: bool) -> Result<StatusStream<S>, ClientError<S>> {
        let watch = request::Body::WatchStatus(types::WatchStatus { awaits_start });
        match self.exchange(watch, self.timeout())? {
            response::Body::Done(_) => Ok(StatusStream {
                connection: self.into_connection(),
                names: PhantomData,
            }),
            _ => Err(ClientError::Malformed(
                "expected the answer that the status is watched".into(),
            )),
        }
    }

    fn call(&mut self, body: request::Body) -> Result<Status<S>, ClientError<S>> {
        match self.exchange(body, self.timeout())? {
            response::Body::Status(status) => Ok(Status {
                state: state_from_wire(status.state).ok_or_else(|| {
                    ClientError::Malformed(format!("unknown session state {}", status.state))
                })?,
                last_reason: Some(status.last_reason).filter(|reason| !reason.is_empty()),
                update_notice: Some(status.update_notice).filter(|notice| !notice.is_empty()),
                problem: Some(status.problem).filter(|problem| !problem.is_empty()),
                getting: status.coming.map(getting_from_wire),
                program_update: status
                    .program_update
                    .as_ref()
                    .and_then(ProgramProgress::from_wire),
            }),
            _ => Err(ClientError::Malformed("expected a status".into())),
        }
    }
}

impl<S: Subsystem> Client<S> {
    /// Makes sure the caller's guest is ready: starts it when it is stopped, and waits at
    /// most `timeout` for it to have finished booting with its agent connected. `waiting` is
    /// called once whenever the state it waits through changes, and what is still to come of the
    /// guest's system, so the caller can show progress. A start that fails, or a guest that has stalled, is an error carrying the
    /// reason the service gives.
    ///
    /// It waits on a watch of the status ([`Client::watch_status`]) that `watch` opens on a
    /// connection of its own the first time it has to wait, which tells each change as it
    /// happens; the time limit bounds that one wait, and nothing asks on a timer. While the start
    /// waits for the guest's system to come to this computer there is no limit, and it counts from
    /// when that is there.
    pub fn ensure_running(
        &mut self,
        timeout: Duration,
        watch: impl FnOnce() -> Result<StatusStream<S>, ClientError<S>>,
        waiting: impl FnMut(&Status<S>),
    ) -> Result<(), ClientError<S>> {
        self.ensure(timeout, watch, None, waiting)
    }

    /// As [`Client::ensure_running`], for an app the user opens, which they may give up with `gives_up` while the
    /// guest's system is still to come. The guest goes on starting for whoever else waits for it. `watch` opens the
    /// watch with [`Client::watch_start`].
    pub fn ensure_running_for_app(
        &mut self,
        timeout: Duration,
        watch: impl FnOnce() -> Result<StatusStream<S>, ClientError<S>>,
        gives_up: &GiveUp,
        waiting: impl FnMut(&Status<S>),
    ) -> Result<(), ClientError<S>> {
        self.ensure(timeout, watch, Some(gives_up), waiting)
    }

    fn ensure(
        &mut self,
        timeout: Duration,
        watch: impl FnOnce() -> Result<StatusStream<S>, ClientError<S>>,
        gives_up: Option<&GiveUp>,
        mut waiting: impl FnMut(&Status<S>),
    ) -> Result<(), ClientError<S>> {
        let watch = move || {
            let stream = watch()?;
            if let Some(gives_up) = gives_up {
                let mut sender = stream.sender()?;
                gives_up.tell_with(move || {
                    // Without the connection the service knows that this one waits no more.
                    let _ = sender.send(Body::StartGivenUp(types::StartGivenUp {}));
                });
            }
            Ok(stream)
        };
        let guest = S::IDENTITY.guest;
        let mut deadline = Instant::now() + timeout;
        let mut status = self.status()?;
        let mut started = false;
        let mut last = None;
        let mut watch = Some(watch);
        let mut stream: Option<StatusStream<S>> = None;
        loop {
            match status.state {
                SessionState::Active | SessionState::Dozing | SessionState::Frozen => return Ok(()),
                SessionState::Stalled => {
                    return Err(ClientError::Service {
                        code: ErrorCode::Unavailable,
                        detail: status.problem.unwrap_or_else(|| {
                            format!("{guest} runs but has taken too long to be ready")
                        }),
                    })
                }
                SessionState::Stopped if started => {
                    return Err(ClientError::Service {
                        code: ErrorCode::Unavailable,
                        detail: status
                            .last_reason
                            .unwrap_or_else(|| format!("{guest} stopped while it was starting")),
                    })
                }
                SessionState::Stopped => {
                    started = true;
                    status = self.start_for(gives_up.is_some())?;
                    continue;
                }
                SessionState::Starting | SessionState::Stopping => {}
            }
            // An app is among those that wait before the user sees that it does, and may give it up.
            if gives_up.is_some() && stream.is_none() {
                stream = watch.take().map(|watch| watch()).transpose()?;
            }
            let now = (status.state, status.getting);
            if last != Some(now) {
                last = Some(now);
                waiting(&status);
            }
            // A start asked for while it was stopping goes in once it has stopped.
            let is_getting = status.getting.is_some();
            let until = (!is_getting).then_some(deadline);
            status = next_status(&mut stream, &mut watch, until)?;
            if is_getting {
                deadline = Instant::now() + timeout;
            }
        }
    }
}

/// Makes sure the caller's guest runs before one of its apps opens. An app opened from its
/// shortcut or bundle is the user asking for the guest, so a stopped guest (never started,
/// stopped by a crash, or left stopped by a restart of the service) is started and waited
/// for. `api` reaches the service, `build` names the caller, and `waiting` is called when it has to
/// wait, so the caller can show that something is happening, and again each time that what is
/// still to come of the guest's system is another. The user may give it up
/// with `gives_up` meanwhile. Every host's window
/// program calls this before it asks for the app, so the app's window opens once the guest is
/// ready. It waits on a watch of the status, which tells each change; nothing asks on a timer.
pub fn ensure_guest_for_app<S: Subsystem>(
    api: &mut dyn Connector,
    build: &str,
    timeout: Duration,
    gives_up: &GiveUp,
    mut waiting: impl FnMut(Option<Getting>),
) -> Result<(), String> {
    let guest = S::IDENTITY.guest;
    let mut client = Client::<S>::connect(&mut *api, build, Duration::from_secs(5))
        .map_err(|e| format!("{guest} cannot be started: {e}"))?;
    let mut told = None;
    let watch = || Client::<S>::connect(api, build, Duration::from_secs(5))?.watch_start();
    client
        .ensure_running_for_app(timeout, watch, gives_up, |status| {
            if told != Some(status.getting) {
                told = Some(status.getting);
                waiting(status.getting);
            }
        })
        .map_err(|e| format!("{guest} did not start: {e}"))
}

/// The state of the caller's guest and every change to it, and the saves of settings, from
/// [`Client::watch_status`].
pub struct StatusStream<S> {
    connection: Box<dyn Connection>,
    names: PhantomData<fn() -> S>,
}

impl<S> StatusStream<S> {
    /// What the service says next, waiting at most `timeout` ([`crate::client::UNTIL_CLOSED`]:
    /// with no limit). `Ok(None)` means nothing came in time; an error means the connection
    /// has ended.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<StatusNews<S>>, ClientError<S>> {
        let frame = match self.connection.recv(wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(None),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::StatusChange(change)),
            }) => StatusNow::from_wire(change).map(|now| Some(StatusNews::Status(now))),
            Ok(Envelope {
                body: Some(Body::SettingsChanged(_)),
            }) => Ok(Some(StatusNews::SettingsChanged)),
            Ok(Envelope {
                body: Some(Body::AndroidVersionsChanged(_)),
            }) => Ok(Some(StatusNews::VersionsChanged)),
            Ok(_) => Err(ClientError::Malformed("expected a status".into())),
            Err(error) => Err(ClientError::Malformed(error.to_string())),
        }
    }

    /// The next status the watch tells (the one it was at when the watch began, then one for
    /// each change), passing over its other news, or a timeout at `deadline`. A command that
    /// waits for its guest to start or stop waits here, with its time limit as `deadline`.
    pub fn next_status(&mut self, deadline: Instant) -> Result<Status<S>, ClientError<S>> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ClientError::Transport(TransportError::Timeout));
            }
            match self.next(left)? {
                Some(StatusNews::Status(now)) => return Ok(now.status()),
                Some(_) => {}
                None => return Err(ClientError::Transport(TransportError::Timeout)),
            }
        }
    }

    /// Ends this stream from another thread: a `next` waiting now returns an error at once,
    /// and so does every later one.
    pub fn closer(&self) -> Result<Closer, ClientError<S>> {
        stream_closer(&*self.connection)
    }

    /// A handle that sends on this stream from another thread while this one waits in
    /// `next`. An error for a transport that cannot share a connection.
    pub fn sender(&self) -> Result<StreamSender<S>, ClientError<S>> {
        stream_sender(&*self.connection)
    }
}

/// The next status from `stream`, which `open` opens the first time it is needed.
fn next_status<S>(
    stream: &mut Option<StatusStream<S>>,
    open: &mut Option<impl FnOnce() -> Result<StatusStream<S>, ClientError<S>>>,
    deadline: Option<Instant>,
) -> Result<Status<S>, ClientError<S>> {
    if stream.is_none() {
        let open = open
            .take()
            .ok_or_else(|| ClientError::Malformed("the watch of the status ended".into()))?;
        *stream = Some(open()?);
    }
    match stream.as_mut() {
        Some(stream) => match deadline {
            Some(deadline) => stream.next_status(deadline),
            None => loop {
                if let Some(StatusNews::Status(now)) = stream.next(UNTIL_CLOSED)? {
                    return Ok(now.status());
                }
            },
        },
        None => Err(ClientError::Malformed(
            "the watch of the status ended".into(),
        )),
    }
}
