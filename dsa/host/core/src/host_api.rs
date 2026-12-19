//! The local API: the service that answers the apps in users' sessions, and the client
//! those apps use.
//!
//! The service takes each caller's user from the transport (the operating system reports
//! it) and acts on that user's Android only. Nothing a client sends can name another user.
//! A connection that breaks the rules is closed; the service and its other connections go
//! on.
//!
//! A client that asks to watch the tasks of its Android ([`HostApiClient::watch_tasks`])
//! gets the tasks there are now, and then the connection carries every change to them, as
//! the compositor needs to keep one window per task.
//!
//! A client that streams input ([`HostApiClient::stream_input`]) sends pointer events on its
//! connection from then on, and the service passes each to the caller's Android as it
//! arrives, without answering, so a pointer that moves fast is never held back.
//!
//! A client that carries the clipboard ([`HostApiClient::watch_clipboard`]) sends the text the
//! user copies on the host, and receives the text the caller's Android copies, on the same
//! connection, unanswered in both directions.
//!
//! The requests only one kind of guest has (for Android: installing an APK, Google Play, ARM
//! translation) are its own part's ([`GuestApi`]): the service hands it every request it does
//! not answer itself, with the connection, so that part may stream on it too.
//! A client that watches links ([`HostApiClient::watch_links`]) receives each web link the
//! caller's Android opens, for the host's browser. A client that sends a file
//! ([`HostApiClient::open_file`]) sends its content in pieces after the first answer, and the
//! service answers again once Android has the file.
//!
//! A client that watches notifications ([`HostApiClient::watch_notifications`]) receives the
//! notifications of the caller's Android as they are posted, changed and removed. What the user
//! does with one on the host goes back with [`HostApiClient::act_on_notification`], on any
//! connection.
//!
//! A client that watches print jobs ([`HostApiClient::watch_print_jobs`]) hears each print job
//! an app in the caller's Android starts, each job to one watcher only, and opens its print
//! dialog for it. It asks for the app's document with [`HostApiClient::lay_out_print_job`], on
//! any connection, and the documents come on the watch. It says what became of each job with
//! [`HostApiClient::report_print_job`], on any connection, and the service passes that to the
//! caller's Android.
//!
//! A client that watches widgets ([`HostApiClient::watch_widgets`]) receives the widgets placed
//! on the caller's desktop, each with where its window goes, then every frame and change. The
//! service remembers where each window is ([`HostApiClient::place_widget`]) in a
//! [`WidgetPlacements`] store, and forgets it when the widget is removed.
//!
//! A client that watches a task's accessibility tree ([`HostApiClient::watch_accessibility`])
//! receives the tree and its changes, and sends actions on its nodes, on the same connection.
//! The caller's Android reads the task's tree only while such a connection is open.

use crate::queue::{Bell, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use dsa_protocol::host_api::types::{self, envelope::Body, request, response, Envelope};
use dsa_protocol::host_api::{decode, send};
use dsa_transport::local::Peer;
use dsa_transport::{Closer, Connection, Connector, Stop, TransportError};
pub(crate) use dsx_api::client::wait_limit;
use dsx_api::client::{Client, IntoClient, Subsystem};
pub use dsx_api::client::{
    GraphicsMemoryList, GraphicsPiece, GraphicsRefusal, ProgramUpdate, UNTIL_CLOSED,
};
pub(crate) use dsx_api::service::error;
use dsx_api::service::{settings_to_wire, Outbox};
pub use dsx_api::service::{
    unknown_request, GuestSettingsWire, NetworkSource, NetworkStatus, NoGuestSettings,
    ServiceFacts, ServiceSettings, UpdateProgram,
};
use dsx_api::tasks::{shortcut_from_wire, shortcut_to_wire, GuestApp};
// The service end of the local API is the shared core's, whatever the guest; DSA's guest is
// an Android ([`HostApiService`]). Its parts keep their old paths here.
pub(crate) use dsx_api::dispatch::{
    app_icon_from_wire, not_a_package, on_off, placement_to_wire, preview_from_wire,
    provider_from_wire, widget_from_wire,
};
pub use dsx_api::dispatch::{
    resize_trace_env, running_of, stop_every, wait_for_status, ApiService, AppOf, GuestApi,
    GuestVersionSource, PerUser, PolicyFollower, UserGuest, UserGuests,
};
pub(crate) use dsx_api::tasks::{
    event_from_wire, installed_from_wire, installed_of, task_from_wire,
};
use std::ops::{Deref, DerefMut};

use crate::accessibility::{
    AccessibilityWatch, ActionRequest, ActionResult, Announcement, GuestAccessibility, TreeUpdate,
};
use crate::app_audio::{self as app_audio, AppAudioStream, AppAudioWatch, VolumeChange};
use crate::app_windows::{AppWindowSettings, AppWindows, FullScreenDefaults};
use crate::apps::{self, UninstallOutcome};
use crate::background::{
    BackgroundApp, BackgroundCommand, BackgroundEvent, BackgroundWatch, MediaCommand, MediaSession,
    Playback,
};
use crate::clipboard::Clip;
use crate::device_identity::{DeviceIdentity, IdentityReport, ImageBuild};
use crate::diagnostics::HostFile;
use crate::drag::{DragChunk, DragItem, DragOffer, DragOut, DragRead};
use crate::files::{self, FileAction, FileTransfer};
use crate::gamepads::{GamepadEvent, GamepadRumble};
use crate::geocode::{GeocodeOutcome, GeocodeQuery};
use crate::guest_log::{DiagnosticsEvent, LogDumpEvent, LogEntry, LogFilter, LogWatch};
use crate::ime::ImeEvent;
use crate::input::{CaptureInput, InputEvent, PointerEvent};
use crate::keys::{KeyEvent, WindowKeys};
use crate::location::{LocationEvent, Wanted};
use crate::memory::{snapshot_from_wire, GuestMemoryReport, MemorySnapshot};
use crate::notifications::{
    Notification, NotificationAction, NotificationButton, NotificationEvent,
};
use crate::print::{PrintEvent, PrintLayout, PrintOutcome};
use crate::resize_trace;
use crate::session::{BackgroundRequest, GuestIdleWatch, Session, SessionError, SessionState};
use crate::settings::Settings;
use crate::share::{ShareOutcome, ShareRequest};
use crate::system_settings::SystemSettings;
use crate::tasks::{
    AppInfo, AppSettingsPage, Task, TaskEvent, TaskRequest, TaskRequestError, TaskWatch,
};
use crate::touch_gestures::TouchGesturesState;
use crate::update::alerts::UpdateAlert;
use crate::widget_stacks;
use crate::widgets::{
    Placement, Widget, WidgetError, WidgetEvent, WidgetFrame, WidgetGallery, WidgetPreview,
    WidgetProvider, WidgetSize,
};
use dsa_protocol::control;

use crate::backup::{BackupReport, BackupService};
use crate::passkeys::{CeremonyResult, PasskeyEvent};
use crate::session::{KeyMintKeyState, RestoreOutcome};

pub use crate::android_api::games::{GamepadList, GamepadListStream, GamepadSender, KeyMapStream};
pub use crate::android_api::host_services::{BackupOutcome, PasskeyCeremonyWatch};

/// How long the service waits for Android to say whether a package is installed.
pub(crate) const PACKAGE_QUERY_WAIT: Duration = Duration::from_secs(10);

/// How long the service waits for Android to say what is dragged out of a window. The user
/// holds the button meanwhile, so it is short: a drag that does not start soon is no drag.
const DRAG_OUT_WAIT: Duration = Duration::from_secs(3);

/// How long the service waits for one piece of a dragged file. The app's content provider
/// may have to fetch or decode it, so it gets longer than a question.
const DRAG_READ_WAIT: Duration = Duration::from_secs(30);

/// How long the service waits for Android to list its widgets.
const WIDGET_LIST_WAIT: Duration = Duration::from_secs(20);

/// How long the service waits for Android to draw the previews asked for at once: up to
/// [`widgets::MAX_PREVIEWS_ASKED`] layouts, each drawn in a fraction of a second.
const WIDGET_PREVIEW_WAIT: Duration = Duration::from_secs(30);

/// How long the service waits for Android to place a widget, which includes the user
/// setting it up when its app asks them to.
pub const WIDGET_ADD_WAIT: Duration = Duration::from_secs(600);

/// One user's Android, as the service drives it: what Android's part of the service asks of
/// it beyond what every guest does ([`UserGuest`]).
pub trait UserAndroid: UserGuest<Subsystem = Dsa> {
    /// The update alerts `user`'s desktop has not shown yet: for the Android image and for
    /// DSA, the latest news about each. The watch of `user`'s notifications carries them.
    fn untold_update_alerts(&self, user: &str) -> Vec<UpdateAlert> {
        let _ = user;
        Vec::new()
    }
    /// `user`'s desktop was given `alert` to show, so it is not given it again.
    fn update_alert_told(&self, user: &str, alert: &UpdateAlert) {
        let _ = (user, alert);
    }
    /// Rings `bell` whenever what [`UserAndroid::untold_update_alerts`] says may have changed:
    /// an alert was raised, or what decides which are told changed. The watch of the user's
    /// notifications waits on it instead of asking every so often. Nothing rings it for an
    /// Android that raises no alerts.
    fn ring_on_update_alerts(&self, bell: &Bell) {
        let _ = bell;
    }
    /// The Android image this running Android waits to restart into, if one does.
    fn restart_pending(&self) -> Option<String> {
        None
    }
    /// Restarts this Android now into the image that waits for it, and returns that image;
    /// `None` when none waits, and nothing restarts. The restart happens on its own after the
    /// answer. An error says why it cannot.
    fn restart_for_update(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// Whether this Android's device is in deep idle (Doze) now, and from now on each change of
    /// that and each report of its memory: what the idle VM trim waits on. `None` when this
    /// Android does not tell.
    fn watch_guest_idle(&self) -> Option<GuestIdleWatch> {
        None
    }
    /// Hands keys `dsa key` presses (or releases) to the window of their task, which runs them
    /// through its app's key map as the keyboard's keys: through the watches of the tasks, as
    /// the window manager watches them. False when this Android has no such task, so the keys
    /// went nowhere. An Android that cannot says so.
    fn window_keys(&self, keys: &WindowKeys) -> Result<bool, TaskRequestError> {
        let _ = keys;
        Err(TaskRequestError::Failed(
            "this Android cannot press keys in its windows".into(),
        ))
    }
    /// The last report of how this Android uses its memory, if it has sent one since it
    /// started.
    fn guest_memory(&self) -> Option<GuestMemoryReport> {
        None
    }
    /// Asks this Android for a memory report now.
    fn request_guest_memory(&self) -> Result<(), TaskRequestError> {
        Err(TaskRequestError::Failed(
            "this Android does not report its memory".into(),
        ))
    }
    /// Rings `bell` whenever what the memory report says of this Android may have changed:
    /// a new report of the guest's memory, the VM's memory growing or given back, a change of
    /// state (Doze among them), an app window opening or closing. The watch of the memory, and
    /// a request that waits for a new report, wait on it instead of asking every so often. An
    /// Android that tells nothing more rings it where its state changes.
    fn ring_on_memory_change(&self, bell: &Bell) {
        self.ring_on_status_change(bell);
    }
    /// The user's host clipboard got `text`, for this Android to take while it is shared.
    fn host_clipboard(&self, text: String);
    /// The text this Android copies from now on, while the clipboard is shared. `None` when
    /// this Android does not share its clipboard at all.
    fn watch_clipboard(&self) -> Option<Receiver<String>>;
    /// The user's host clipboard got an image, as PNG, for this Android to take while the
    /// clipboard is shared. An Android that shares only text drops it.
    fn host_clipboard_image(&self, png: Vec<u8>) {
        let _ = png;
    }
    /// The text and the images this Android copies from now on, while the clipboard is
    /// shared. `None` when this Android shares only text, or nothing; its text then comes from
    /// [`UserAndroid::watch_clipboard`].
    fn watch_clips(&self) -> Option<Receiver<crate::clipboard::Clip>> {
        None
    }
    /// Sends a file to this Android, which asks the user which app opens or takes it.
    fn open_file(&self, file: &FileTransfer) -> Result<(), TaskRequestError> {
        let _ = file;
        Err(TaskRequestError::Failed(
            "this Android does not take files".into(),
        ))
    }
    /// The address (a WebDAV URL on the loopback address) the host's file manager opens this
    /// Android's shared storage at. It starts this Android when it is stopped.
    fn android_files(&self) -> Result<String, String> {
        Err("this Android does not show its files on the host".into())
    }
    /// As [`UserAndroid::android_files`], with the shared storage served under `token`, the
    /// first segment of every path, instead of one the session makes up. The files door uses
    /// the user's own key here, so the address it keeps does not change between sessions.
    fn android_files_with_token(&self, token: &str) -> Result<String, String> {
        let _ = token;
        Err("this Android does not show its files on the host".into())
    }
    /// The notifications of this Android from now on. `None` when it does not report them.
    fn watch_notifications(&self) -> Option<Receiver<NotificationEvent>> {
        None
    }
    /// What this Android's apps share with the host from now on. `None` when it does not
    /// share with the host.
    fn watch_shares(&self) -> Option<Receiver<ShareRequest>> {
        None
    }
    /// Tells this Android what became of one of its shares.
    fn share_result(&self, share_id: u32, outcome: &ShareOutcome) -> Result<(), TaskRequestError> {
        let _ = (share_id, outcome);
        Err(TaskRequestError::Failed(
            "this Android does not share with the host".into(),
        ))
    }
    /// The user's app data backup the host keeps, if this Android has one. It answers while
    /// Android is stopped too.
    fn backup(&self) -> Option<Arc<BackupService>> {
        None
    }
    /// Has this Android back up every app now, and waits until it has.
    fn backup_now(&self) -> Result<control::BackupRunResult, TaskRequestError> {
        Err(TaskRequestError::Failed(
            "this Android keeps no backups on the host".into(),
        ))
    }
    /// Installs the apps of the backup this Android does not have, then restores every app's
    /// data from the backup.
    fn restore_backup(&self) -> Result<RestoreOutcome, TaskRequestError> {
        Err(TaskRequestError::Failed(
            "this Android keeps no backups on the host".into(),
        ))
    }
    /// Turns this Android's backup on or off, telling Android at once; off with
    /// `delete_backups`, removes the backups made so far and their key.
    fn set_backup(&self, on: bool, delete_backups: bool) -> Result<BackupReport, TaskRequestError> {
        let _ = (on, delete_backups);
        Err(TaskRequestError::Failed(
            "this Android keeps no backups on the host".into(),
        ))
    }
    /// How this Android's KeyMint root key is protected on the host. `None` when its KeyMint
    /// takes no root key from the host.
    fn keymint_key_state(&self) -> Option<KeyMintKeyState> {
        None
    }
    /// This Android's KeyMint root key, encrypted under the user's backup key, to carry to
    /// another computer.
    fn export_keys(&self) -> Result<Vec<u8>, String> {
        Err("this Android's KeyMint takes no root key from the host".into())
    }
    /// Takes the KeyMint root key from a key backup made on another computer, opened with the
    /// user's recovery key.
    fn import_keys(&self, recovery_key: &str, data: &[u8]) -> Result<(), String> {
        let _ = (recovery_key, data);
        Err("this Android's KeyMint takes no root key from the host".into())
    }
    /// This Android's data was reset: its KeyMint root key goes, and the next start makes a
    /// new one.
    fn forget_keymint_root_key(&self) {}
    /// The passkey ceremonies of this Android from now on. `None` when it uses no passkeys of
    /// the host.
    fn watch_passkeys(&self) -> Option<Receiver<PasskeyEvent>> {
        None
    }
    /// Tells this Android what became of a passkey ceremony.
    fn passkey_result(&self, id: u64, result: CeremonyResult) -> Result<(), TaskRequestError> {
        let _ = (id, result);
        Err(TaskRequestError::Failed(
            "this Android uses no passkeys of the host".into(),
        ))
    }
    /// Serves this Android's speech and spelling from now on. `None` when it takes none from
    /// the host.
    fn serve_language(&self) -> Option<crate::language::relay::Served> {
        None
    }
    /// An answer of client `server`'s for this Android's speech and spelling.
    fn language_answer(&self, server: u64, envelope: control::Envelope) -> Result<(), String> {
        let _ = (server, envelope);
        Err("this Android takes no speech or spelling from the host".into())
    }
    /// Client `server` no longer serves this Android's speech and spelling.
    fn language_server_gone(&self, server: u64) {
        let _ = server;
    }
    /// The user's host system settings, which this Android follows: its time zone, languages,
    /// regional format, theme and accent color.
    fn set_system_settings(&self, settings: SystemSettings) {
        let _ = settings;
    }
    /// A change to the user's game controllers, which this Android shows its apps as gamepads.
    fn gamepad(&self, event: GamepadEvent) {
        let _ = event;
    }
    /// The rumble effects apps in this Android play on the user's controllers, from now on.
    /// `None` when this Android takes no controllers.
    fn watch_gamepad_rumble(&self) -> Option<Receiver<GamepadRumble>> {
        None
    }
    /// The apps that run in the background in this Android and every change to them.
    /// `None` when it does not report them.
    fn watch_background(&self) -> Option<BackgroundWatch> {
        None
    }
    /// The apps that run in the background in this Android now, and its media sessions.
    fn background_apps(&self) -> (Vec<BackgroundApp>, Vec<MediaSession>) {
        (Vec::new(), Vec::new())
    }
    /// Passes what the user did with an app that runs in the background to this Android.
    fn background_action(&self, request: BackgroundRequest) -> Result<(), TaskRequestError> {
        let _ = request;
        Err(TaskRequestError::Failed(
            "this Android does not report the apps that run in the background".into(),
        ))
    }
    /// Gives this Android the volume the user set for one of its apps on the host.
    fn set_app_volume(&self, change: &VolumeChange) -> Result<(), TaskRequestError> {
        let _ = change;
        Err(TaskRequestError::Failed(
            "this Android takes no app volumes from the host".into(),
        ))
    }
    /// Passes what the user did with a notification on the host to this Android.
    fn notification_action(&self, action: NotificationAction) -> Result<(), TaskRequestError> {
        let _ = action;
        Err(TaskRequestError::Failed(
            "this Android does not show its notifications on the host".into(),
        ))
    }
    /// Uninstalls the user app `package` and says how it went.
    fn uninstall_app(&self, package: &str) -> Result<UninstallOutcome, TaskRequestError> {
        let _ = package;
        Err(TaskRequestError::Failed(
            "this Android cannot uninstall apps".into(),
        ))
    }
    /// Reads this Android's log: the records the host holds that pass `filter`, then each new
    /// one. This Android reads its log only while a watch lasts. `None` when it cannot send
    /// its log.
    fn watch_log(&self, filter: LogFilter) -> Option<LogWatch> {
        let _ = filter;
        None
    }
    /// Why this Android's log is not coming, when it is known: Android was stopped because
    /// its image speaks another protocol than this host. A reader of the log is told, since
    /// otherwise it waits for records that cannot come.
    fn log_problem(&self) -> Option<String> {
        None
    }
    /// Asks this Android for everything its log holds now that passes `filter`.
    fn dump_log(
        &self,
        filter: LogFilter,
    ) -> Result<std::sync::mpsc::Receiver<LogDumpEvent>, TaskRequestError> {
        let _ = filter;
        Err(TaskRequestError::Failed(
            "this Android cannot send its log".into(),
        ))
    }
    /// The records of this Android's log the host holds now, oldest first.
    fn recent_log(&self) -> Vec<LogEntry> {
        Vec::new()
    }
    /// Asks this Android for its diagnostics.
    fn collect_diagnostics(
        &self,
    ) -> Result<std::sync::mpsc::Receiver<DiagnosticsEvent>, TaskRequestError> {
        Err(TaskRequestError::Failed(
            "this Android cannot gather its diagnostics".into(),
        ))
    }
}

impl UserGuest for Session {
    type Subsystem = crate::host_api::Dsa;

    fn state(&self) -> SessionState {
        Session::state(self)
    }

    fn last_reason(&self) -> Option<String> {
        Session::last_reason(self).map(|reason| reason.to_string())
    }

    /// What keeps the guest from being ready; while nothing does, what the last start left out
    /// (a device that ended the VM's host process), so the status says Android runs without it.
    fn problem(&self) -> Option<String> {
        Session::problem(self)
            .map(|problem| problem.to_string())
            .or_else(|| Session::left_out(self))
    }

    /// On a stopped session, returns once it has moved on, so that what the caller reads
    /// next is the start's progress or its failure, never the state from before it.
    fn start(&self) {
        // Named through the trait: `self.start_because` would pick Session's own method,
        // which only sends the request and returns before the session has moved on.
        UserGuest::start_because(self, "a start request");
    }

    fn start_because(&self, reason: &str) {
        if Session::state(self) != SessionState::Stopped {
            return Session::start_because(self, reason);
        }
        let events = self.events();
        Session::start_because(self, reason);
        let _ = events.recv_timeout(Duration::from_secs(5));
    }

    fn stop(&self) {
        Session::stop(self)
    }

    fn guest_part(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    fn vm_id(&self) -> Option<String> {
        Session::vm_id(self)
    }

    fn ring_on_status_change(&self, bell: &Bell) {
        Session::ring_on_change(self, bell)
    }

    fn watch_tasks(&self) -> Option<TaskWatch> {
        Some(Session::watch_tasks(self))
    }

    fn keep_installed(
        &self,
        kept: crate::session::KeptApps,
        keeper: crate::session::InstalledKeeper,
    ) {
        Session::keep_installed(self, kept, keeper)
    }

    fn window_manager_watching(&self, watching: bool) {
        Session::window_manager_watching(self, watching)
    }

    fn request(&self, request: TaskRequest) -> Result<(), TaskRequestError> {
        Session::request(self, request).map_err(request_error)
    }

    fn pointer(&self, event: &PointerEvent) -> Result<(), TaskRequestError> {
        Session::pointer(self, event).map_err(request_error)
    }

    fn key(&self, event: &KeyEvent) -> Result<(), TaskRequestError> {
        Session::key(self, event).map_err(request_error)
    }

    fn ime(&self, event: &ImeEvent) -> Result<(), TaskRequestError> {
        Session::ime(self, event).map_err(request_error)
    }

    fn captured(&self, event: &CaptureInput) -> Result<(), TaskRequestError> {
        Session::captured(self, event).map_err(request_error)
    }

    fn freeze(&self) -> Result<(), TaskRequestError> {
        Session::freeze(self).map_err(request_error)
    }

    fn freeze_when_idle(&self, on: bool) {
        Session::freeze_when_idle(self, on)
    }

    fn share_clipboard(&self, on: bool) {
        Session::share_clipboard(self, on)
    }

    fn watch_location(&self) -> Option<Receiver<Wanted>> {
        Some(Session::watch_location(self))
    }

    fn watch_geocoding(&self) -> Option<Receiver<GeocodeQuery>> {
        Some(Session::watch_geocoding(self))
    }

    fn geocode_result(
        &self,
        query_id: u32,
        outcome: &GeocodeOutcome,
    ) -> Result<(), TaskRequestError> {
        Session::geocode_result(self, query_id, outcome).map_err(request_error)
    }

    fn host_location(&self, event: LocationEvent) {
        Session::host_location(self, event)
    }

    fn serve_bluetooth(&self) -> Option<crate::bluetooth::relay::Served> {
        Some(Session::serve_bluetooth(self))
    }

    fn bluetooth_answer(&self, server: u64, envelope: control::Envelope) -> Result<(), String> {
        Session::bluetooth_answer(self, server, envelope)
    }

    fn bluetooth_server_gone(&self, server: u64) {
        Session::bluetooth_server_gone(self, server)
    }

    fn device_port_listening(&self, port: u32) {
        Session::device_port_listening(self, port)
    }

    fn graphics_memory(&self) -> Option<Arc<dyn crate::graphics_memory::GraphicsMemoryHost>> {
        Session::graphics_memory(self)
    }

    fn graphics_memory_unavailable(&self) -> Option<String> {
        Session::graphics_memory_unavailable(self)
    }

    fn fixed_graphics_memory(&self) -> Option<crate::graphics_memory::DataWindow> {
        Session::fixed_graphics_memory(self)
    }

    fn dns_answered_by_host(&self) -> Option<bool> {
        Session::dns_answered_by_host(self)
    }

    fn watch_links(&self) -> Option<Receiver<String>> {
        Some(Session::watch_links(self))
    }

    fn share_folders(&self, on: bool, folders: Vec<String>) {
        Session::share_folders(self, on, folders)
    }

    fn trust_host_certificates(&self, on: bool) {
        Session::trust_host_certificates(self, on)
    }

    fn host_certificates(&self) -> Vec<crate::host_certificates::ImportedCertificate> {
        Session::host_certificates(self)
    }

    fn watch_print_jobs(&self) -> Option<Receiver<PrintEvent>> {
        Some(Session::watch_print_jobs(self))
    }

    fn lay_out_print_job(
        &self,
        job_id: u32,
        layout_id: u32,
        layout: &PrintLayout,
    ) -> Result<(), TaskRequestError> {
        Session::lay_out_print_job(self, job_id, layout_id, layout).map_err(request_error)
    }

    fn print_result(&self, job_id: u32, outcome: &PrintOutcome) -> Result<(), TaskRequestError> {
        Session::print_result(self, job_id, outcome).map_err(request_error)
    }

    fn release_print_document(&self, job_id: u32, layout_id: u32) {
        Session::release_print_document(self, job_id, layout_id)
    }

    fn watch_widgets(&self) -> Option<crate::session::WidgetWatch> {
        Some(Session::watch_widgets(self))
    }

    fn watch_app_audio(&self) -> Option<AppAudioWatch> {
        Some(Session::watch_app_audio(self))
    }

    fn widgets(&self) -> Vec<(i32, WidgetProvider)> {
        Session::widgets(self)
    }

    fn announce_widgets(&self, ids: &[i32]) {
        Session::announce_widgets(self, ids)
    }

    fn widget_providers(&self) -> Result<Vec<WidgetProvider>, WidgetError> {
        Session::widget_providers(self, WIDGET_LIST_WAIT).map_err(widget_error)
    }

    fn widget_gallery(&self, lazy_previews: bool) -> Result<WidgetGallery, WidgetError> {
        Session::widget_gallery(self, lazy_previews, WIDGET_LIST_WAIT).map_err(widget_error)
    }

    fn widget_previews(&self, providers: &[String]) -> Result<Vec<WidgetPreview>, WidgetError> {
        Session::widget_previews(self, providers, WIDGET_PREVIEW_WAIT).map_err(widget_error)
    }

    fn add_widget(&self, provider: &str) -> Result<i32, WidgetError> {
        Session::add_widget(self, provider, WIDGET_ADD_WAIT).map_err(widget_error)
    }

    fn remove_widget(&self, widget_id: i32) -> Result<(), TaskRequestError> {
        Session::remove_widget(self, widget_id).map_err(request_error)
    }

    fn reconfigure_widget(&self, widget_id: i32) -> Result<(), WidgetError> {
        Session::reconfigure_widget(self, widget_id, WIDGET_ADD_WAIT).map_err(widget_error)
    }

    fn resize_widget(&self, widget_id: i32, size: WidgetSize) -> Result<(), TaskRequestError> {
        Session::resize_widget(self, widget_id, size).map_err(request_error)
    }

    fn widget_pointer(&self, pointer: control::WidgetPointer) -> Result<(), TaskRequestError> {
        Session::widget_pointer(self, pointer).map_err(request_error)
    }

    fn drag_out(&self, out: DragOut) -> Result<Option<DragOffer>, TaskRequestError> {
        Session::drag_out(self, out, DRAG_OUT_WAIT).map_err(request_error)
    }

    fn read_drag(&self, read: DragRead) -> Result<DragChunk, TaskRequestError> {
        Session::read_drag(self, read, DRAG_READ_WAIT).map_err(request_error)
    }

    fn end_drag(&self, drag_id: u32, dropped: bool) -> Result<(), TaskRequestError> {
        Session::end_drag(self, drag_id, dropped).map_err(request_error)
    }

    fn refresh_apps(&self) -> Result<(), TaskRequestError> {
        Session::refresh_apps(self, apps::REFRESH_WAIT).map_err(request_error)
    }

    fn open_app_settings_page(
        &self,
        package: Option<&str>,
        page: AppSettingsPage,
    ) -> Result<(), TaskRequestError> {
        Session::open_app_settings_page(self, package, page).map_err(request_error)
    }

    fn watch_accessibility(&self, task_id: i32) -> Option<AccessibilityWatch> {
        Some(Session::watch_accessibility(self, task_id))
    }

    fn accessibility_action(
        &self,
        task_id: i32,
        action: &ActionRequest,
    ) -> Result<(), TaskRequestError> {
        Session::accessibility_action(self, task_id, action).map_err(request_error)
    }

    fn watch_widget_accessibility(&self, widget_id: i32) -> Option<AccessibilityWatch> {
        Some(Session::watch_widget_accessibility(self, widget_id))
    }

    fn widget_accessibility_action(
        &self,
        widget_id: i32,
        action: &ActionRequest,
    ) -> Result<(), TaskRequestError> {
        Session::widget_accessibility_action(self, widget_id, action).map_err(request_error)
    }

    fn open_app_settings(&self, package: Option<&str>) -> Result<(), TaskRequestError> {
        Session::open_app_settings(self, package).map_err(request_error)
    }
}

impl UserAndroid for Session {
    fn watch_guest_idle(&self) -> Option<GuestIdleWatch> {
        Some(Session::watch_guest_idle(self))
    }

    fn watch_log(&self, filter: LogFilter) -> Option<LogWatch> {
        Some(Session::watch_log(self, filter))
    }

    fn log_problem(&self) -> Option<String> {
        Session::log_problem(self)
    }

    fn dump_log(
        &self,
        filter: LogFilter,
    ) -> Result<std::sync::mpsc::Receiver<LogDumpEvent>, TaskRequestError> {
        Session::dump_log(self, filter).map_err(request_error)
    }

    fn recent_log(&self) -> Vec<LogEntry> {
        Session::recent_log(self)
    }

    fn collect_diagnostics(
        &self,
    ) -> Result<std::sync::mpsc::Receiver<DiagnosticsEvent>, TaskRequestError> {
        Session::collect_diagnostics(self).map_err(request_error)
    }

    fn window_keys(&self, keys: &WindowKeys) -> Result<bool, TaskRequestError> {
        Ok(Session::window_keys(self, keys))
    }

    fn guest_memory(&self) -> Option<GuestMemoryReport> {
        Session::guest_memory(self)
    }

    fn request_guest_memory(&self) -> Result<(), TaskRequestError> {
        Session::request_guest_memory(self).map_err(request_error)
    }

    fn ring_on_memory_change(&self, bell: &Bell) {
        Session::ring_on_memory_change(self, bell)
    }

    fn host_clipboard(&self, text: String) {
        Session::host_clipboard(self, text)
    }

    fn watch_clipboard(&self) -> Option<Receiver<String>> {
        Some(Session::watch_clipboard(self))
    }

    fn host_clipboard_image(&self, png: Vec<u8>) {
        Session::host_clipboard_image(self, png)
    }

    fn watch_clips(&self) -> Option<Receiver<crate::clipboard::Clip>> {
        Some(Session::watch_clips(self))
    }

    fn watch_shares(&self) -> Option<Receiver<ShareRequest>> {
        Some(Session::watch_shares(self))
    }

    fn share_result(&self, share_id: u32, outcome: &ShareOutcome) -> Result<(), TaskRequestError> {
        Session::share_result(self, share_id, outcome).map_err(request_error)
    }

    fn serve_language(&self) -> Option<crate::language::relay::Served> {
        Some(Session::serve_language(self))
    }

    fn language_answer(&self, server: u64, envelope: control::Envelope) -> Result<(), String> {
        Session::language_answer(self, server, envelope)
    }

    fn language_server_gone(&self, server: u64) {
        Session::language_server_gone(self, server)
    }

    fn set_system_settings(&self, settings: SystemSettings) {
        Session::set_system_settings(self, settings)
    }

    fn gamepad(&self, event: GamepadEvent) {
        Session::gamepad(self, event)
    }

    fn watch_gamepad_rumble(&self) -> Option<Receiver<GamepadRumble>> {
        Some(Session::watch_gamepad_rumble(self))
    }

    fn open_file(&self, file: &FileTransfer) -> Result<(), TaskRequestError> {
        Session::open_file(self, file).map_err(request_error)
    }

    fn android_files(&self) -> Result<String, String> {
        Session::android_files(self)
    }

    fn android_files_with_token(&self, token: &str) -> Result<String, String> {
        Session::android_files_with_token(self, token)
    }

    fn watch_notifications(&self) -> Option<Receiver<NotificationEvent>> {
        Some(Session::watch_notifications(self))
    }

    fn notification_action(&self, action: NotificationAction) -> Result<(), TaskRequestError> {
        Session::notification_action(self, action).map_err(request_error)
    }

    fn backup(&self) -> Option<Arc<BackupService>> {
        Session::backup(self)
    }

    fn backup_now(&self) -> Result<control::BackupRunResult, TaskRequestError> {
        Session::backup_now(self).map_err(request_error)
    }

    fn restore_backup(&self) -> Result<RestoreOutcome, TaskRequestError> {
        Session::restore_backup(self).map_err(request_error)
    }

    fn set_backup(&self, on: bool, delete_backups: bool) -> Result<BackupReport, TaskRequestError> {
        Session::set_backup(self, on, delete_backups).map_err(request_error)
    }

    fn keymint_key_state(&self) -> Option<KeyMintKeyState> {
        Session::keymint_key_state(self)
    }

    fn export_keys(&self) -> Result<Vec<u8>, String> {
        Session::export_keys(self)
    }

    fn import_keys(&self, recovery_key: &str, data: &[u8]) -> Result<(), String> {
        Session::import_keys(self, recovery_key, data)
    }

    fn forget_keymint_root_key(&self) {
        Session::forget_keymint_root_key(self)
    }

    fn watch_passkeys(&self) -> Option<Receiver<PasskeyEvent>> {
        Session::watch_passkeys(self)
    }

    fn passkey_result(&self, id: u64, result: CeremonyResult) -> Result<(), TaskRequestError> {
        Session::passkey_result(self, id, result).map_err(TaskRequestError::Failed)
    }

    fn watch_background(&self) -> Option<BackgroundWatch> {
        Some(Session::watch_background(self))
    }

    fn set_app_volume(&self, change: &VolumeChange) -> Result<(), TaskRequestError> {
        Session::set_app_volume(self, change);
        Ok(())
    }

    fn background_apps(&self) -> (Vec<BackgroundApp>, Vec<MediaSession>) {
        Session::background_apps(self)
    }

    fn background_action(&self, request: BackgroundRequest) -> Result<(), TaskRequestError> {
        Session::background_action(self, request).map_err(request_error)
    }

    fn uninstall_app(&self, package: &str) -> Result<UninstallOutcome, TaskRequestError> {
        Session::uninstall_app(self, package, apps::UNINSTALL_WAIT).map_err(request_error)
    }
}

fn widget_error(error: SessionError) -> WidgetError {
    match error {
        SessionError::WidgetRefused(why) => WidgetError::Refused(why),
        other => match request_error(other) {
            TaskRequestError::NotRunning(why) => WidgetError::NotRunning(why),
            TaskRequestError::Failed(why) => WidgetError::Refused(why),
        },
    }
}

pub(crate) fn request_error(error: SessionError) -> TaskRequestError {
    match error {
        SessionError::NotActive(state @ (SessionState::Starting | SessionState::Stalled)) => {
            TaskRequestError::NotRunning(format!(
                "Android is {state}, not ready yet; `dsa status` says how far it has got"
            ))
        }
        SessionError::NotActive(state) => TaskRequestError::NotRunning(format!(
            "Android is {state}, not running; start it first (dsa start)"
        )),
        other => TaskRequestError::Failed(other.to_string()),
    }
}

/// The service end of the local API, for DSA: its users' guests are Androids.
pub type HostApiService = ApiService<dyn UserAndroid>;

/// Finds or creates the Android of a user: the users' guests as Android's side of the service
/// reaches them.
pub trait UserAndroids: UserGuests<dyn UserAndroid> {
    /// The Android of `user`, as [`UserGuests::guest`] finds it.
    fn android(&self, user: &str) -> Result<Arc<dyn UserAndroid>, String> {
        self.guest(user)
    }
}

impl<T: ?Sized + UserGuests<dyn UserAndroid>> UserAndroids for T {}

/// How far an update of DSA itself has got: the shared core's.
pub use dsx_api::status::ProgramPhase;

/// Where an update of DSA itself stands.
pub type ProgramProgress = dsx_api::status::ProgramProgress<Dsa>;

/// The local API message that carries a controller change.
pub(crate) fn gamepad_to_wire(event: &GamepadEvent) -> types::GamepadEvent {
    use types::gamepad_event::Event;
    let event = match event {
        GamepadEvent::Connected(info) => Event::Connected(types::GamepadConnected {
            pad_id: info.pad_id,
            name: info.name.clone(),
            vendor_id: u32::from(info.vendor_id),
            product_id: u32::from(info.product_id),
            rumble: info.rumble,
        }),
        GamepadEvent::Disconnected { pad_id } => {
            Event::Disconnected(types::GamepadDisconnected { pad_id: *pad_id })
        }
        GamepadEvent::State(state) => Event::State(types::GamepadState {
            pad_id: state.pad_id,
            buttons: state.buttons,
            left_x: i32::from(state.left_x),
            left_y: i32::from(state.left_y),
            right_x: i32::from(state.right_x),
            right_y: i32::from(state.right_y),
            left_trigger: u32::from(state.left_trigger),
            right_trigger: u32::from(state.right_trigger),
        }),
    };
    types::GamepadEvent { event: Some(event) }
}

/// How a guest app travels in the local API's messages.
impl GuestApp for AppInfo {
    fn to_wire(self) -> types::AppInfo {
        types::AppInfo {
            package_name: self.package_name,
            label: self.label,
            icon_png: self.icon_png,
            version_name: self.version_name,
            version_code: self.version_code,
            first_install_time_ms: self.first_install_time_ms,
            last_update_time_ms: self.last_update_time_ms,
            system_app: self.system_app,
            app_bytes: self.app_bytes,
            data_bytes: self.data_bytes,
            cache_bytes: self.cache_bytes,
            native_libraries: self.native_libraries.to_wire(),
            primary_abi: self.primary_abi,
            caption_icon_png: self.caption_icon_png,
            multiple_windows: self.multiple_windows,
            root: self.root,
            shortcuts: self.shortcuts.into_iter().map(shortcut_to_wire).collect(),
            shared_user_id: self.shared_user_id,
            game: self.game,
        }
    }

    fn from_wire(app: types::AppInfo) -> AppInfo {
        AppInfo {
            package_name: app.package_name,
            label: app.label,
            icon_png: app.icon_png,
            version_name: app.version_name,
            version_code: app.version_code,
            first_install_time_ms: app.first_install_time_ms,
            last_update_time_ms: app.last_update_time_ms,
            system_app: app.system_app,
            app_bytes: app.app_bytes,
            data_bytes: app.data_bytes,
            cache_bytes: app.cache_bytes,
            primary_abi: app.primary_abi,
            native_libraries: app.native_libraries.as_slice().into(),
            caption_icon_png: app.caption_icon_png,
            multiple_windows: app.multiple_windows,
            root: app.root,
            shortcuts: app.shortcuts.into_iter().map(shortcut_from_wire).collect(),
            shared_user_id: app.shared_user_id,
            game: app.game,
        }
    }
}

fn tasks_from_wire(tasks: types::Tasks) -> TaskList {
    TaskList {
        installed: tasks.installed.and_then(installed_from_wire),
        tasks: tasks.tasks.into_iter().map(task_from_wire).collect(),
        frames: tasks
            .frames
            .into_iter()
            .map(|frames| (frames.task_id, frames.display_id))
            .collect(),
        apps: tasks.apps.into_iter().map(AppInfo::from_wire).collect(),
    }
}

/// Carries a stream with a client both ways until either side ends it, as
/// [`dsx_api::service::carry_stream`] does, with the subsystem's name on its thread.
pub(crate) fn carry_stream<S: Subsystem>(
    connection: Box<dyn Connection>,
    peer: &Peer,
    what: &str,
    bell: Bell,
    outbound: impl FnMut(&Outbox) -> bool + Send,
    inbound: impl FnMut(Vec<u8>, &Outbox) -> bool,
) {
    dsx_api::service::carry_stream::<S>(connection, peer, what, bell, outbound, inbound)
}

/// The sending half of a stream from the service, from its `sender`: the shared core's
/// ([`dsx_api::client::StreamSender`]), with the clipboard's sending, whose clips are DSA's.
pub struct StreamSender(dsx_api::client::StreamSender<Dsa>);

impl Deref for StreamSender {
    type Target = dsx_api::client::StreamSender<Dsa>;

    fn deref(&self) -> &dsx_api::client::StreamSender<Dsa> {
        &self.0
    }
}

impl DerefMut for StreamSender {
    fn deref_mut(&mut self) -> &mut dsx_api::client::StreamSender<Dsa> {
        &mut self.0
    }
}

impl StreamSender {
    /// Says that the host's clipboard got `clip`, as [`ClipboardStream::send`] and
    /// [`ClipboardStream::send_image`] do.
    pub fn send_clip(&mut self, clip: &Clip) -> Result<(), ClientError> {
        match clip {
            Clip::Text(text) => self.send(Body::ClipboardText(types::ClipboardText {
                text: text.clone(),
            })),
            Clip::Image(png) => {
                crate::clipboard::check_image(png).map_err(ClientError::Malformed)?;
                self.send(Body::ClipboardImage(types::ClipboardImage {
                    png: png.to_vec(),
                }))
            }
        }
    }
}

/// Gives the client streams the two handles a follower needs to wait in `next` with no time
/// limit: one that ends the wait from another thread, and one that sends meanwhile.
macro_rules! stream_handles {
    ($($stream:ty),*) => {
        $(impl $stream {
            /// Ends this stream from another thread: a `next` waiting now returns an error at
            /// once, and so does every later one.
            pub fn closer(&self) -> Result<Closer, ClientError> {
                dsx_api::client::stream_closer(&*self.connection)
            }

            /// A handle that sends on this stream from another thread while this one waits in
            /// `next`. An error for a transport that cannot share a connection.
            pub fn sender(&self) -> Result<StreamSender, ClientError> {
                dsx_api::client::stream_sender(&*self.connection).map(StreamSender)
            }
        })*
    };
}

stream_handles!(
    TaskStream,
    NotificationStream,
    ClipboardStream,
    ShareStream,
    WidgetStream,
    MemoryStream,
    PasskeyCeremonyWatch,
    BackgroundStream,
    crate::app_audio::AppAudioStream
);

/// How long a client waits for the service to say the guest has a file: sending 64 MiB into
/// the guest takes seconds, and each chunk may wait half a minute for the agent.
const FILE_ANSWER_WAIT: Duration = Duration::from_secs(5 * 60);

/// Says which Android image the next start boots ([`GuestVersionSource`]).
pub type AndroidVersionSource = GuestVersionSource;

/// How long the service waits for the fresh memory report it asks the guest for.
pub(crate) const MEMORY_WAIT: Duration = Duration::from_secs(3);

/// Says what the build of the image a user's guest starts from is, by user.
pub type ImageBuildSource = Arc<dyn Fn(&str) -> Option<ImageBuild> + Send + Sync>;

/// Names the host's log files that go in a user's diagnostics archive: the service's own and
/// those of the processes in that user's session, never another user's.
pub type HostLogs = Arc<dyn Fn(&str) -> Vec<HostFile> + Send + Sync>;

/// Now as an ISO 8601 UTC stamp, as the root approval log writes times.
pub(crate) fn now_stamp() -> String {
    resize_trace::utc_stamp(
        std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

fn identity_report(body: response::Body) -> Result<IdentityReport, ClientError> {
    match body {
        response::Body::DeviceIdentity(report) => {
            Ok(crate::device_identity::report_from_wire(report))
        }
        _ => Err(ClientError::Malformed(
            "expected the device identity".into(),
        )),
    }
}

fn versions_from_wire(wire: types::AndroidVersions) -> crate::update::versions::VersionReport {
    let text = |s: String| Some(s).filter(|s| !s.is_empty());
    crate::update::versions::VersionReport {
        version: wire.version,
        android_major: wire.android_major,
        build: wire.build,
        build_id: text(wire.build_id),
        security_patch: text(wire.security_patch),
        channel: crate::update::versions::Channel::from_wire(wire.chosen_major),
        supported_majors: wire.supported_majors,
        target_major: wire.target_major,
        on_trial: wire.on_trial,
        notice: text(wire.notice),
        restart_pending: text(wire.restart_pending),
    }
}

/// The caller's Android as the service reported it.
pub type Status = dsx_api::status::Status<Dsa>;

/// The caller's Android as a watch of the status reports it ([`HostApiClient::watch_status`]):
/// what [`Status`] says, and the runtime ID of its VM while one runs.
pub type StatusNow = dsx_api::status::StatusNow<Dsa>;

/// What a watch of the status says ([`StatusStream::next`]).
pub type StatusNews = dsx_api::status::StatusNews<Dsa>;

/// The tasks of the caller's Android as the service reported them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskList {
    /// In task ID order.
    pub tasks: Vec<Task>,
    /// The display of each task whose frames have been placed, as `(task_id, display_id)`,
    /// in task ID order.
    pub frames: Vec<(i32, u32)>,
    /// The name and icon of each app that has a task, in package order.
    pub apps: Vec<AppInfo>,
    /// The apps installed in the Android that a launcher lists, in package order; `None`
    /// until it has said which.
    pub installed: Option<Vec<AppInfo>>,
}

impl TaskList {
    /// The events that bring an empty list of tasks to this one: the installed apps when
    /// they are known, then every app, then every task, then every task's display.
    pub fn events(&self) -> Vec<TaskEvent> {
        let installed = self.installed.clone().map(TaskEvent::Installed);
        let apps = installed
            .into_iter()
            .chain(self.apps.iter().cloned().map(TaskEvent::App));
        let tasks = self.tasks.iter().cloned().map(TaskEvent::Updated);
        let frames = self
            .frames
            .iter()
            .map(|(task_id, display_id)| TaskEvent::Frames {
                task_id: *task_id,
                display_id: *display_id,
            });
        apps.chain(tasks).chain(frames).collect()
    }
}

/// How long Android may take to start before opening an app gives up.
pub const APP_START_ANDROID: Duration = Duration::from_secs(360);

/// Makes sure the caller's Android runs before one of its apps opens. An app opened from its
/// shortcut or bundle is the user asking for Android, so a stopped Android (never started,
/// stopped by a crash, or left stopped by a restart of the service) is started and waited
/// for. `api` reaches the service, `build` names the caller, and `waiting` is called once when
/// it has to wait, so the caller can show that something is happening. Every host's window
/// program calls this before it asks for the app, so the app's window opens once Android is
/// ready. It waits on a watch of the status, which tells each change; nothing asks on a timer.
pub fn ensure_android_for_app(
    api: &mut dyn Connector,
    build: &str,
    timeout: Duration,
    waiting: impl FnMut(),
) -> Result<(), String> {
    dsx_api::status::ensure_guest_for_app::<Dsa>(api, build, timeout, waiting)
}

/// DSA as the local API client knows it: the name the client's errors say ("the DSA
/// service").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dsa {}

impl Subsystem for Dsa {
    const IDENTITY: dsx_base::identity::Identity = crate::IDENTITY;
    const DISPLAY_MODEL: dsx_window::compositor::display_model::DisplayModel = crate::DISPLAY_MODEL;
    const GUEST_MODEL: dsx_window::guest_model::GuestModel = crate::GUEST_MODEL;
    type App = AppInfo;
}

/// Why a local API call failed.
pub type ClientError = dsx_api::client::ClientError<Dsa>;
/// The speech and spelling requests of the caller's Android, from
/// [`HostApiClient::serve_language_services`].
pub type LanguageServiceStream = dsx_api::client::LanguageServiceStream<Dsa>;
/// The Bluetooth messages of the caller's Android, from [`HostApiClient::serve_bluetooth`].
pub type BluetoothServiceStream = dsx_api::client::BluetoothServiceStream<Dsa>;
/// The location between the host and the caller's Android, from
/// [`HostApiClient::watch_location`].
pub type LocationStream = dsx_api::client::LocationStream<Dsa>;
/// The address lookups of the caller's Android, from [`HostApiClient::watch_geocoding`].
pub type GeocodeStream = dsx_api::client::GeocodeStream<Dsa>;
/// The web links the caller's Android opens, from [`HostApiClient::watch_links`].
pub type LinkStream = dsx_api::client::LinkStream<Dsa>;
/// The print jobs of the caller's Android, from [`HostApiClient::watch_print_jobs`].
pub type PrintStream = dsx_api::client::PrintStream<Dsa>;

/// The client end of the local API: the shared core's client, with the requests only
/// Android has. Every request of the core's ([`Client`]) is reached through it as well.
pub struct HostApiClient(pub(crate) Client<Dsa>);

impl Deref for HostApiClient {
    type Target = Client<Dsa>;

    fn deref(&self) -> &Client<Dsa> {
        &self.0
    }
}

impl DerefMut for HostApiClient {
    fn deref_mut(&mut self) -> &mut Client<Dsa> {
        &mut self.0
    }
}

impl IntoClient for HostApiClient {
    type Subsystem = Dsa;

    fn into_client(self) -> Client<Dsa> {
        self.0
    }
}

/// Tells the service that the caller has just started listening on its Android's device port
/// `port`, as [`dsx_api::client::report_device_port`] does.
pub fn report_device_port(api: &mut dyn Connector, build: &str, port: u32) -> Result<(), String> {
    dsx_api::client::report_device_port::<Dsa>(api, build, port)
}

impl HostApiClient {
    /// Connects through `connector` and completes the handshake, waiting at most `timeout`
    /// for each step.
    pub fn connect(
        connector: &mut dyn Connector,
        build: &str,
        timeout: Duration,
    ) -> Result<HostApiClient, ClientError> {
        Client::connect(connector, build, timeout).map(HostApiClient)
    }

    /// Sends `body` and returns the answer's body, as [`Client::exchange`] does.
    pub fn exchange(
        &mut self,
        body: request::Body,
        timeout: Duration,
    ) -> Result<response::Body, ClientError> {
        self.0.exchange(body, timeout)
    }

    /// As [`Client::watch_location`]: the client is used up.
    pub fn watch_location(self) -> Result<LocationStream, ClientError> {
        self.0.watch_location()
    }

    /// As [`Client::serve_language_services`]: the client is used up.
    pub fn serve_language_services(self) -> Result<LanguageServiceStream, ClientError> {
        self.0.serve_language_services()
    }

    /// As [`Client::serve_bluetooth`]: the client is used up.
    pub fn serve_bluetooth(self) -> Result<BluetoothServiceStream, ClientError> {
        self.0.serve_bluetooth()
    }

    /// As [`Client::watch_links`]: the client is used up.
    pub fn watch_links(self) -> Result<LinkStream, ClientError> {
        self.0.watch_links()
    }

    /// As [`Client::watch_print_jobs`]: the client is used up.
    pub fn watch_print_jobs(self) -> Result<PrintStream, ClientError> {
        self.0.watch_print_jobs()
    }

    /// As [`Client::watch_geocoding`]: the client is used up.
    pub fn watch_geocoding(self) -> Result<GeocodeStream, ClientError> {
        self.0.watch_geocoding()
    }

    /// Erases the caller's Android data (installed apps, accounts and app data) and puts a
    /// fresh data disk in its place. Android is stopped first; the system image and the
    /// settings stay. Waits as long as stopping Android and making the disk take.
    pub fn reset_data(&mut self) -> Result<(), ClientError> {
        match self.exchange(
            request::Body::ResetData(types::ResetData {}),
            crate::data_reset::RESET_ANSWER_WAIT,
        )? {
            response::Body::Done(_) => Ok(()),
            _ => Err(ClientError::Malformed(
                "expected the answer that the data was reset".into(),
            )),
        }
    }

    /// Tells the service whether the caller's window manager can turn the host's touch
    /// gestures off, which the settings then report.
    pub fn report_touch_gestures(&mut self, state: &TouchGesturesState) -> Result<(), ClientError> {
        self.done(request::Body::ReportTouchGestures(
            types::ReportTouchGestures {
                state: state.as_str().to_string(),
                problem: state.problem().to_string(),
            },
        ))
    }

    /// How much memory the caller's Android takes, in the guest and on the host. The service
    /// asks Android for a fresh report first, so this takes a moment.
    pub fn memory(&mut self) -> Result<MemorySnapshot, ClientError> {
        let timeout = self.timeout() + MEMORY_WAIT;
        self.get_memory(false, timeout)
    }

    /// How much memory the caller's Android takes, with the guest's last report as it is: what
    /// a client that follows [`HostApiClient::watch_memory`] reads at each change.
    pub fn last_memory(&mut self) -> Result<MemorySnapshot, ClientError> {
        let timeout = self.timeout();
        self.get_memory(true, timeout)
    }

    fn get_memory(
        &mut self,
        last_report: bool,
        timeout: Duration,
    ) -> Result<MemorySnapshot, ClientError> {
        match self.exchange(
            request::Body::GetMemory(types::GetMemory { last_report }),
            timeout,
        )? {
            response::Body::Memory(memory) => Ok(snapshot_from_wire(memory)),
            _ => Err(ClientError::Malformed(
                "expected the memory of the caller's Android".into(),
            )),
        }
    }

    /// Watches for changes to what [`HostApiClient::last_memory`] answers: the guest's reports,
    /// the VM's memory growing or given back, the state, the app windows. Each
    /// [`MemoryStream::next`] waits for the next one. The connection carries nothing else from
    /// here on, so the client is used up.
    pub fn watch_memory(mut self) -> Result<MemoryStream, ClientError> {
        match self.exchange(
            request::Body::WatchMemory(types::WatchMemory {}),
            self.timeout(),
        )? {
            response::Body::Done(_) => Ok(MemoryStream {
                connection: self.0.into_connection(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the answer that the memory is watched".into(),
            )),
        }
    }

    /// The app tasks of the caller's Android.
    pub fn tasks(&mut self) -> Result<TaskList, ClientError> {
        match self.exchange(
            request::Body::ListTasks(types::ListTasks {}),
            self.timeout(),
        )? {
            response::Body::Tasks(tasks) => Ok(tasks_from_wire(tasks)),
            _ => Err(ClientError::Malformed("expected the list of tasks".into())),
        }
    }

    /// The settings of the caller's DSA, with what the service says about itself.
    /// Which Android version runs and which can be chosen.
    pub fn android_versions(
        &mut self,
    ) -> Result<crate::update::versions::VersionReport, ClientError> {
        let body = request::Body::GetAndroidVersions(types::GetAndroidVersions {});
        match self.exchange(body, self.timeout())? {
            response::Body::AndroidVersions(report) => Ok(versions_from_wire(report)),
            _ => Err(ClientError::Malformed(
                "expected the Android versions".into(),
            )),
        }
    }

    /// Chooses the Android version this computer follows. `erase_data` agrees to erasing
    /// every user's Android data when it is older than the running one.
    pub fn use_android_version(
        &mut self,
        channel: crate::update::versions::Channel,
        erase_data: bool,
    ) -> Result<crate::update::versions::VersionReport, ClientError> {
        let body = request::Body::UseAndroidVersion(types::UseAndroidVersion {
            major: channel.to_wire(),
            erase_data,
        });
        match self.exchange(body, self.timeout())? {
            response::Body::AndroidVersions(report) => Ok(versions_from_wire(report)),
            _ => Err(ClientError::Malformed(
                "expected the Android versions".into(),
            )),
        }
    }

    /// Restarts the caller's Android now into the Android image that waits for it. Returns the
    /// image it restarts into (`None` when none waits) and what happens next, in words.
    pub fn restart_for_update(&mut self) -> Result<(Option<String>, String), ClientError> {
        let body = request::Body::RestartForUpdate(types::RestartForUpdate {});
        match self.exchange(body, self.timeout())? {
            response::Body::UpdateRestart(restart) => Ok((
                Some(restart.version).filter(|version| !version.is_empty()),
                restart.detail,
            )),
            _ => Err(ClientError::Malformed(
                "expected the answer to a restart into the new Android image".into(),
            )),
        }
    }

    /// The settings of the caller's DSA, with the guest's own as `guest` reads them.
    pub fn settings(
        &mut self,
        guest: &dyn GuestSettingsWire,
    ) -> Result<ServiceSettings, ClientError> {
        self.settings_wire()
            .map(|settings| ServiceSettings::from_wire(settings, guest))
    }

    /// The settings as the service answered them, for a guest's side that reads its own part
    /// of them too.
    pub fn settings_wire(&mut self) -> Result<types::Settings, ClientError> {
        match self.exchange(
            request::Body::GetSettings(types::GetSettings {}),
            self.timeout(),
        )? {
            response::Body::Settings(settings) => Ok(settings),
            _ => Err(ClientError::Malformed("expected the settings".into())),
        }
    }

    /// The device identity the caller chose, and every value as Android reports it from its
    /// next start.
    pub fn device_identity(&mut self) -> Result<(DeviceIdentity, DeviceIdentity), ClientError> {
        let report = self.device_identity_report()?;
        Ok((report.chosen, report.effective))
    }

    /// The caller's device identity in full: what they chose, what Android reports, the
    /// defaults and where each came from.
    pub fn device_identity_report(&mut self) -> Result<IdentityReport, ClientError> {
        let body = request::Body::GetDeviceIdentity(types::GetDeviceIdentity {});
        identity_report(self.exchange(body, self.timeout())?)
    }

    /// Replaces the caller's device identity with `identity`, and returns it as
    /// [`device_identity`](Self::device_identity) does.
    pub fn set_device_identity(
        &mut self,
        identity: &DeviceIdentity,
    ) -> Result<(DeviceIdentity, DeviceIdentity), ClientError> {
        let report = self.set_device_identity_report(identity)?;
        Ok((report.chosen, report.effective))
    }

    /// Replaces the caller's device identity with `identity`, and returns it as
    /// [`device_identity_report`](Self::device_identity_report) does.
    pub fn set_device_identity_report(
        &mut self,
        identity: &DeviceIdentity,
    ) -> Result<IdentityReport, ClientError> {
        let body = request::Body::SetDeviceIdentity(types::SetDeviceIdentity {
            identity: Some(crate::device_identity::to_wire(identity)),
        });
        identity_report(self.exchange(body, self.timeout())?)
    }

    /// Replaces the settings of the caller's DSA, the guest's own as `guest` writes them, and
    /// returns them as the service now keeps them.
    pub fn set_settings(
        &mut self,
        settings: &Settings,
        guest: &dyn GuestSettingsWire,
    ) -> Result<ServiceSettings, ClientError> {
        self.set_settings_wire(settings, guest)
            .map(|answer| ServiceSettings::from_wire(answer, guest))
    }

    /// Replaces the settings as [`set_settings`](Self::set_settings) does, and returns them as
    /// the service answered, for a guest's side that reads its own part of them too.
    pub fn set_settings_wire(
        &mut self,
        settings: &Settings,
        guest: &dyn GuestSettingsWire,
    ) -> Result<types::Settings, ClientError> {
        let body = request::Body::SetSettings(types::SetSettings {
            settings: Some(settings_to_wire(settings, &ServiceFacts::default(), guest)),
        });
        match self.exchange(body, self.timeout())? {
            response::Body::Settings(settings) => Ok(settings),
            _ => Err(ClientError::Malformed("expected the settings".into())),
        }
    }

    /// The address (a WebDAV URL on the loopback address) the host's file manager opens the
    /// caller's Android shared storage at. The service starts the caller's Android when it is
    /// stopped.
    pub fn android_files(&mut self) -> Result<String, ClientError> {
        let body = request::Body::GetAndroidFiles(types::GetAndroidFiles {});
        match self.exchange(body, self.timeout())? {
            response::Body::AndroidFiles(files) => Ok(files.location),
            _ => Err(ClientError::Malformed(
                "expected where Android's files are".into(),
            )),
        }
    }

    /// The apps installed in the caller's Android that a launcher lists, in package order;
    /// `None` until it has said which since the service started.
    pub fn installed_apps(&mut self) -> Result<Option<Vec<AppInfo>>, ClientError> {
        self.list_apps(false)
    }

    /// The apps installed in the caller's Android, as [`HostApiClient::installed_apps`], after
    /// Android has read them again, so their sizes are current. Needs the Android to be running.
    pub fn refreshed_apps(&mut self) -> Result<Option<Vec<AppInfo>>, ClientError> {
        self.list_apps(true)
    }

    fn list_apps(&mut self, refresh: bool) -> Result<Option<Vec<AppInfo>>, ClientError> {
        let timeout = if refresh {
            self.timeout()
                .max(apps::REFRESH_WAIT + Duration::from_secs(5))
        } else {
            self.timeout()
        };
        match self.exchange(
            request::Body::ListApps(types::ListApps { refresh }),
            timeout,
        )? {
            response::Body::InstalledApps(installed) => Ok(installed_from_wire(installed)),
            _ => Err(ClientError::Malformed(
                "expected the list of installed apps".into(),
            )),
        }
    }

    /// Opens Android's own settings of `package` in a window of its own, or Android's list of
    /// every app when it is `None`.
    pub fn open_app_settings(&mut self, package: Option<&str>) -> Result<(), ClientError> {
        self.open_app_settings_page(package, AppSettingsPage::Details)
    }

    /// Opens one of Android's settings pages of `package` (`page`) in a window of its own:
    /// its info, its aspect ratio or whether it opens the links it supports.
    pub fn open_app_settings_page(
        &mut self,
        package: Option<&str>,
        page: AppSettingsPage,
    ) -> Result<(), ClientError> {
        let page = match page {
            AppSettingsPage::Details => types::AppSettingsPage::Details,
            AppSettingsPage::AspectRatio => types::AppSettingsPage::AspectRatio,
            AppSettingsPage::OpenByDefault => types::AppSettingsPage::OpenByDefault,
            AppSettingsPage::Notifications => types::AppSettingsPage::Notifications,
        };
        self.done(request::Body::OpenAppSettings(types::OpenAppSettings {
            package_name: package.unwrap_or_default().to_string(),
            page: page as i32,
        }))
    }

    /// Uninstalls the user app `package` from the caller's Android and says how it went.
    pub fn uninstall_app(&mut self, package: &str) -> Result<UninstallOutcome, ClientError> {
        match self.exchange(
            request::Body::UninstallApp(types::UninstallApp {
                package_name: package.to_string(),
            }),
            self.timeout()
                .max(apps::UNINSTALL_WAIT + Duration::from_secs(5)),
        )? {
            response::Body::UninstallResult(result) => Ok(UninstallOutcome::from_wire(result)),
            _ => Err(ClientError::Malformed(
                "expected how the uninstall went".into(),
            )),
        }
    }

    /// Tells the caller's Android the title bar band the task windows draw at each density a
    /// task can draw at on the host's monitors.
    pub fn set_caption_geometry(
        &mut self,
        bands: &[crate::tasks::DensityCaption],
    ) -> Result<(), ClientError> {
        self.done(request::Body::SetCaptionGeometry(
            types::SetCaptionGeometry {
                caption: bands
                    .iter()
                    .map(|band| types::DensityCaption {
                        density_dpi: band.density_dpi,
                        height: band.height,
                        start_width: band.start_width,
                        end_width: band.end_width,
                        app_drawn_height: band.app_drawn_height,
                    })
                    .collect(),
            },
        ))
    }

    /// Carries out `request` against the caller's Android.
    pub fn request(&mut self, request: &TaskRequest) -> Result<(), ClientError> {
        match request {
            TaskRequest::Close { task_id } => self.close_task(*task_id),
            TaskRequest::Launch { package_name } => self.launch_app(package_name),
            TaskRequest::NewWindow { package_name } => self.new_window(package_name),
            TaskRequest::OpenAppSettings { package_name, page } => {
                self.open_app_settings_page(Some(package_name), *page)
            }
            TaskRequest::Resize {
                task_id,
                width,
                height,
                live,
            } => self.resize_task(*task_id, *width, *height, *live),
            TaskRequest::SetDensity {
                task_id,
                density_dpi,
                forced,
            } => self.set_task_density(*task_id, *density_dpi, *forced),
            TaskRequest::SetOverlayDensity {
                overlay_id,
                density_dpi,
            } => self.set_overlay_density(*overlay_id, *density_dpi),
            TaskRequest::SetCaption {
                task_id,
                height,
                start_width,
                end_width,
                app_drawn_height,
            } => self.set_task_caption(
                *task_id,
                *height,
                *start_width,
                *end_width,
                *app_drawn_height,
            ),
            TaskRequest::SetFullScreen { task_id, in_window } => {
                self.set_task_full_screen(*task_id, *in_window)
            }
            TaskRequest::SetReturnSize {
                task_id,
                width,
                height,
            } => self.set_task_return_size(*task_id, *width, *height),
            TaskRequest::SetTurnSize {
                task_id,
                width,
                height,
            } => self.set_task_turn_size(*task_id, *width, *height),
            TaskRequest::RequestFrame { task_id } => self.request_task_frame(*task_id),
            TaskRequest::AnswerKeys { press_id, outcome } => {
                self.answer_window_keys(*press_id, *outcome)
            }
            TaskRequest::CaptionCompat {
                below_title_bar,
                keep_focus,
                title_bar_contract,
                desktop_caption,
            } => self.set_caption_compat(
                below_title_bar,
                keep_focus,
                title_bar_contract,
                desktop_caption,
            ),
            TaskRequest::CaptionGeometry { bands } => self.set_caption_geometry(bands),
            TaskRequest::WindowsShown { shown } => self.set_windows_shown(*shown),
            TaskRequest::TasksShown { task_ids } => self.set_tasks_shown(task_ids),
            TaskRequest::StopApp { package_name } => self.stop_app(package_name),
            TaskRequest::LaunchShortcut {
                package_name,
                shortcut_id,
            } => self.launch_shortcut(package_name, shortcut_id),
            TaskRequest::AnswerPinShortcut {
                request_id,
                accepted,
            } => self.answer_pin_shortcut(*request_id, *accepted),
        }
    }

    /// Watches the app tasks of the caller's Android. The connection carries nothing else
    /// from here on, so the client is used up.
    pub fn watch_tasks(self) -> Result<TaskStream, ClientError> {
        self.watch_tasks_as(false)
    }

    /// Watches the tasks as the caller's window manager, which shows them as windows: the
    /// stream carries the keys of `dsa key` too, and the window manager answers each press
    /// ([`TaskRequest::AnswerKeys`]). The connection carries nothing else from here on.
    pub fn watch_tasks_as_window_manager(self) -> Result<TaskStream, ClientError> {
        self.watch_tasks_as(true)
    }

    fn watch_tasks_as(mut self, window_manager: bool) -> Result<TaskStream, ClientError> {
        match self.exchange(
            request::Body::WatchTasks(types::WatchTasks { window_manager }),
            self.timeout(),
        )? {
            response::Body::Tasks(tasks) => Ok(TaskStream {
                connection: self.0.into_connection(),
                current: tasks_from_wire(tasks),
            }),
            _ => Err(ClientError::Malformed("expected the list of tasks".into())),
        }
    }

    /// Reads the guest log of the caller's Android: the records the service holds that pass
    /// `filter`, then each new one; with `dump`, what Android's log holds now, then the end.
    /// The connection carries nothing else from here on, so the client is used up.
    pub fn watch_log(
        mut self,
        filter: &LogFilter,
        dump: bool,
    ) -> Result<crate::guest_log_api::LogReader, ClientError> {
        match self.exchange(
            request::Body::WatchLog(filter.to_host_api(dump)),
            self.timeout(),
        )? {
            response::Body::Done(_) => Ok(crate::guest_log_api::LogReader::new(
                self.0.into_connection(),
            )),
            _ => Err(ClientError::Malformed(
                "expected the answer that the log is sent".into(),
            )),
        }
    }

    /// Gathers the diagnostics of the caller's Android and of DSA on this computer into one
    /// zip archive. The connection carries nothing else from here on, so the client is used up.
    pub fn collect_diagnostics(
        mut self,
    ) -> Result<crate::guest_log_api::DiagnosticsReader, ClientError> {
        match self.exchange(
            request::Body::CollectDiagnostics(types::CollectDiagnostics {}),
            self.timeout(),
        )? {
            response::Body::Done(_) => Ok(crate::guest_log_api::DiagnosticsReader::new(
                self.0.into_connection(),
            )),
            _ => Err(ClientError::Malformed(
                "expected the answer that the diagnostics are gathered".into(),
            )),
        }
    }

    /// Streams input to the caller's Android. The connection carries nothing else from here
    /// on, so the client is used up.
    pub fn stream_input(mut self) -> Result<InputStream, ClientError> {
        match self.exchange(
            request::Body::StreamInput(types::StreamInput {}),
            self.timeout(),
        )? {
            response::Body::Done(_) => Ok(InputStream {
                connection: self.0.into_connection(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the answer that input may be sent".into(),
            )),
        }
    }

    /// Carries the clipboard between the host and the caller's Android. The connection carries
    /// nothing else from here on, so the client is used up.
    pub fn watch_clipboard(mut self) -> Result<ClipboardStream, ClientError> {
        match self.exchange(
            request::Body::WatchClipboard(types::WatchClipboard {}),
            self.timeout(),
        )? {
            response::Body::Done(_) => Ok(ClipboardStream {
                connection: self.0.into_connection(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the answer that the clipboard is carried".into(),
            )),
        }
    }

    /// Gives the caller's Android the system settings of the caller's host session.
    pub fn set_system_settings(&mut self, settings: &SystemSettings) -> Result<(), ClientError> {
        self.done(request::Body::SetSystemSettings(types::SetSystemSettings {
            settings: Some(settings.to_wire()),
        }))
    }

    /// Carries the caller's game controllers to its Android, and their rumble back. The
    /// connection carries nothing else from here on, so the client is used up.
    pub fn watch_gamepads(mut self) -> Result<GamepadStream, ClientError> {
        match self.exchange(
            request::Body::WatchGamepads(types::WatchGamepads {}),
            self.timeout(),
        )? {
            response::Body::Done(_) => Ok(GamepadStream {
                connection: self.0.into_connection(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the answer that the controllers are carried".into(),
            )),
        }
    }

    /// The caller's window settings for every app that has any.
    pub fn app_window_settings(&mut self) -> Result<Vec<AppWindowSettings>, ClientError> {
        Ok(self.app_windows()?.apps)
    }

    /// The caller's window settings for every app that has any, with the full screen choices
    /// every app without its own follows: what a window manager reads.
    pub fn app_windows(&mut self) -> Result<AppWindows, ClientError> {
        let body = request::Body::ListAppWindowSettings(types::ListAppWindowSettings {});
        match self.exchange(body, self.timeout())? {
            response::Body::AppWindowSettings(list) => Ok(AppWindows {
                apps: list
                    .apps
                    .iter()
                    .map(|app| AppWindowSettings::from_wire(&crate::GUEST_MODEL, app))
                    .collect(),
                defaults: FullScreenDefaults::from_wire(list.defaults.as_ref()),
            }),
            _ => Err(ClientError::Malformed(
                "expected the window settings of apps".into(),
            )),
        }
    }

    /// Replaces the caller's window settings for one app, and returns every app's as they are
    /// now.
    pub fn set_app_window_settings(
        &mut self,
        app: &AppWindowSettings,
    ) -> Result<Vec<AppWindowSettings>, ClientError> {
        let body = request::Body::SetAppWindowSettings(types::SetAppWindowSettings {
            app: Some(app.to_wire(&crate::GUEST_MODEL)),
        });
        app_windows_report(self.exchange(body, self.timeout())?)
    }

    /// Watches the accessibility tree of the caller's task `task_id`: its tree and the answers
    /// to actions arrive on the stream, which also sends the actions. The caller's Android
    /// reads the tree until the stream is dropped. The connection carries nothing else from
    /// here on, so the client is used up.
    pub fn watch_accessibility(self, task_id: i32) -> Result<AccessibilityStream, ClientError> {
        self.watch_tree(types::WatchAccessibility {
            task_id,
            widget_id: 0,
        })
    }

    /// Watches the accessibility tree of the caller's desktop widget `widget_id`: the nodes
    /// of the widget's own views, with bounds in pixels of its image. Otherwise the same as
    /// [`HostApiClient::watch_accessibility`]: the caller's Android reads the widget's nodes
    /// until the stream is dropped, and the client is used up.
    pub fn watch_widget_accessibility(
        self,
        widget_id: i32,
    ) -> Result<AccessibilityStream, ClientError> {
        self.watch_tree(types::WatchAccessibility {
            task_id: 0,
            widget_id,
        })
    }

    fn watch_tree(
        mut self,
        watch: types::WatchAccessibility,
    ) -> Result<AccessibilityStream, ClientError> {
        match self.exchange(request::Body::WatchAccessibility(watch), self.timeout())? {
            response::Body::Done(_) => Ok(AccessibilityStream {
                connection: self.0.into_connection(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the answer that the tree is watched".into(),
            )),
        }
    }

    /// Sends `file` to the caller's Android, which asks the user which app opens or takes it.
    /// Returns once Android has asked. The connection ends with the transfer, so the client
    /// is used up.
    pub fn open_file(mut self, file: &FileTransfer) -> Result<(), ClientError> {
        let action = match file.action {
            FileAction::View => types::FileAction::View,
            FileAction::Send => types::FileAction::Send,
        };
        let id = self.next_id();
        self.exchange(
            request::Body::OpenFile(types::OpenFile {
                name: file.name.clone(),
                size: file.content.len() as u64,
                action: action as i32,
                package: file.package.clone(),
            }),
            self.timeout(),
        )
        .and_then(|body| match body {
            response::Body::Done(_) => Ok(()),
            _ => Err(ClientError::Malformed(
                "expected the answer that the file is taken".into(),
            )),
        })?;
        for piece in file.content.chunks(files::LOCAL_CHUNK_BYTES) {
            send(
                self.connection(),
                Body::FileChunk(types::FileChunk {
                    data: piece.to_vec(),
                }),
            )
            .map_err(ClientError::Transport)?;
        }
        match self.answer(id, FILE_ANSWER_WAIT)? {
            response::Body::Done(_) => Ok(()),
            _ => Err(ClientError::Malformed(
                "expected the answer that Android has the file".into(),
            )),
        }
    }

    /// As [`Client::watch_status`]: the client is used up.
    pub fn watch_status(self) -> Result<StatusStream, ClientError> {
        self.0.watch_status()
    }

    /// As [`Client::start`], under the path the window code names it by.
    pub fn start(&mut self) -> Result<Status, ClientError> {
        self.0.start()
    }

    /// As [`Client::stop`], under the path the window code names it by.
    pub fn stop(&mut self) -> Result<Status, ClientError> {
        self.0.stop()
    }

    /// Watches the notifications of the caller's Android. The connection carries nothing
    /// else from here on, so the client is used up.
    pub fn watch_notifications(mut self) -> Result<NotificationStream, ClientError> {
        match self.exchange(
            request::Body::WatchNotifications(types::WatchNotifications {}),
            self.timeout(),
        )? {
            response::Body::Done(_) => Ok(NotificationStream {
                connection: self.0.into_connection(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the answer that notifications are watched".into(),
            )),
        }
    }

    /// Passes what the user did with a notification on the host to the caller's Android.
    pub fn act_on_notification(&mut self, action: &NotificationAction) -> Result<(), ClientError> {
        let act = match action {
            NotificationAction::Open { key } => types::ActOnNotification {
                key: key.clone(),
                action: types::NotificationAction::Open as i32,
                ..Default::default()
            },
            NotificationAction::Dismiss { key } => types::ActOnNotification {
                key: key.clone(),
                action: types::NotificationAction::Dismiss as i32,
                ..Default::default()
            },
            NotificationAction::Button {
                key,
                button,
                title,
                reply,
            } => types::ActOnNotification {
                key: key.clone(),
                action: types::NotificationAction::Button as i32,
                button: *button,
                button_title: title.clone(),
                reply_text: reply.clone(),
            },
        };
        self.done(request::Body::ActOnNotification(act))
    }

    /// The apps that run in the background in the caller's Android, and its media sessions.
    pub fn background_apps(
        &mut self,
    ) -> Result<(Vec<BackgroundApp>, Vec<MediaSession>), ClientError> {
        match self.exchange(
            request::Body::ListBackgroundApps(types::ListBackgroundApps {}),
            self.timeout(),
        )? {
            response::Body::BackgroundApps(list) => Ok(background_from_wire(list)),
            _ => Err(ClientError::Malformed(
                "expected the apps that run in the background".into(),
            )),
        }
    }

    /// Watches what the apps of the caller's Android share with the host. The connection
    /// carries nothing else from here on, so the client is used up.
    pub fn watch_shares(mut self) -> Result<ShareStream, ClientError> {
        match self.exchange(
            request::Body::WatchShares(types::WatchShares {}),
            self.timeout(),
        )? {
            response::Body::Done(_) => Ok(ShareStream {
                connection: self.0.into_connection(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the answer that shares are watched".into(),
            )),
        }
    }

    /// Tells the caller's Android what became of one of its shares.
    pub fn report_share(
        &mut self,
        share_id: u32,
        outcome: &ShareOutcome,
    ) -> Result<(), ClientError> {
        self.done(request::Body::ReportShare(outcome.to_host_api(share_id)))
    }

    /// Watches which app each output of the caller's Android's sound plays and its volume. The
    /// connection carries nothing else from here on, so the client is used up.
    pub fn watch_app_audio(mut self) -> Result<AppAudioStream, ClientError> {
        match self.exchange(
            request::Body::WatchAppAudio(types::WatchAppAudio {}),
            self.timeout(),
        )? {
            response::Body::AppAudio(list) => Ok(AppAudioStream {
                streams: app_audio::streams_from_host_api(list, crate::background::valid_package),
                connection: self.0.into_connection(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the outputs of Android's sound".into(),
            )),
        }
    }

    /// Watches the apps that run in the background in the caller's Android. The connection
    /// carries nothing else from here on, so the client is used up.
    pub fn watch_background(mut self) -> Result<BackgroundStream, ClientError> {
        match self.exchange(
            request::Body::WatchBackgroundApps(types::WatchBackgroundApps {}),
            self.timeout(),
        )? {
            response::Body::BackgroundApps(list) => {
                let (apps, media) = background_from_wire(list);
                Ok(BackgroundStream {
                    apps,
                    media,
                    connection: self.0.into_connection(),
                })
            }
            _ => Err(ClientError::Malformed(
                "expected the apps that run in the background".into(),
            )),
        }
    }

    /// Passes what the user did with an app that runs in the background to the caller's
    /// Android.
    pub fn act_on_background(
        &mut self,
        package: &str,
        command: BackgroundCommand,
    ) -> Result<(), ClientError> {
        let (kind, action) = match command {
            BackgroundCommand::Open => (types::BackgroundAppCommand::Open, 0),
            BackgroundCommand::Action(index) => (
                types::BackgroundAppCommand::Action,
                i32::try_from(index).unwrap_or(i32::MAX),
            ),
            BackgroundCommand::Stop => (types::BackgroundAppCommand::Stop, 0),
        };
        self.done(request::Body::ActOnBackgroundApp(
            types::ActOnBackgroundApp {
                package_name: package.to_string(),
                command: kind as i32,
                action,
            },
        ))
    }

    /// Runs a media key's command on the package's media session.
    pub fn control_media(
        &mut self,
        package: &str,
        command: MediaCommand,
    ) -> Result<(), ClientError> {
        let command = match command {
            MediaCommand::Play => types::MediaCommand::Play,
            MediaCommand::Pause => types::MediaCommand::Pause,
            MediaCommand::Next => types::MediaCommand::Next,
            MediaCommand::Previous => types::MediaCommand::Previous,
            MediaCommand::Stop => types::MediaCommand::Stop,
        };
        self.done(request::Body::ControlMedia(types::ControlMedia {
            package_name: package.to_string(),
            command: command as i32,
        }))
    }

    /// The pointer left a task's window with a button held (`out`): what an app in the
    /// caller's Android drags out of it, or `None` when nothing is being dragged.
    pub fn drag_out(&mut self, out: DragOut) -> Result<Option<DragOffer>, ClientError> {
        match self.exchange(
            request::Body::DragOut(types::DragOut {
                task_id: out.task_id,
                x: out.x,
                y: out.y,
                tool: out.tool,
                pointer_id: out.pointer_id,
            }),
            self.timeout().max(DRAG_OUT_WAIT + Duration::from_secs(2)),
        )? {
            response::Body::DragOffer(offer) if offer.items.is_empty() => Ok(None),
            response::Body::DragOffer(offer) => Ok(Some(DragOffer {
                drag_id: offer.drag_id,
                items: offer
                    .items
                    .into_iter()
                    .enumerate()
                    .map(|(index, item)| DragItem::from_wire(item, index))
                    .collect(),
            })),
            _ => Err(ClientError::Malformed(
                "expected what is dragged out of the window".into(),
            )),
        }
    }

    /// Part of a file of a drag [`drag_out`](Self::drag_out) handed over.
    pub fn read_drag(&mut self, read: DragRead) -> Result<DragChunk, ClientError> {
        match self.exchange(
            request::Body::ReadDrag(types::ReadDrag {
                drag_id: read.drag_id,
                item: read.item,
                offset: read.offset,
                length: read.length,
            }),
            self.timeout().max(DRAG_READ_WAIT + Duration::from_secs(5)),
        )? {
            response::Body::DragData(data) => Ok(DragChunk {
                data: data.data,
                end: data.end,
            }),
            _ => Err(ClientError::Malformed(
                "expected part of the dragged file".into(),
            )),
        }
    }

    /// The widgets the apps in the caller's Android offer, in label order.
    pub fn widget_providers(&mut self) -> Result<Vec<WidgetProvider>, ClientError> {
        self.list_widget_providers(false)
            .map(|gallery| gallery.providers)
    }

    /// The widgets the apps in the caller's Android offer, in label order, without their
    /// previews, and the icon of each app that offers one: what a gallery grouped by app
    /// shows before the user opens an app. The previews of the widgets it shows come from
    /// [`widget_previews`](Self::widget_previews).
    pub fn widget_gallery(&mut self) -> Result<WidgetGallery, ClientError> {
        self.list_widget_providers(true)
    }

    fn list_widget_providers(&mut self, lazy_previews: bool) -> Result<WidgetGallery, ClientError> {
        match self.exchange(
            request::Body::ListWidgetProviders(types::ListWidgetProviders { lazy_previews }),
            self.timeout()
                .max(WIDGET_LIST_WAIT + Duration::from_secs(5)),
        )? {
            response::Body::WidgetProviders(list) => Ok(WidgetGallery {
                providers: list.providers.into_iter().map(provider_from_wire).collect(),
                app_icons: list.app_icons.into_iter().map(app_icon_from_wire).collect(),
            }),
            _ => Err(ClientError::Malformed(
                "expected the widgets on offer".into(),
            )),
        }
    }

    /// The previews of the widgets `providers` names (at most
    /// [`widgets::MAX_PREVIEWS_ASKED`]), each the best its app gives, in the order asked.
    pub fn widget_previews(
        &mut self,
        providers: &[String],
    ) -> Result<Vec<WidgetPreview>, ClientError> {
        match self.exchange(
            request::Body::GetWidgetPreviews(types::GetWidgetPreviews {
                providers: providers.to_vec(),
            }),
            self.timeout()
                .max(WIDGET_PREVIEW_WAIT + Duration::from_secs(5)),
        )? {
            response::Body::WidgetPreviews(list) => {
                Ok(list.previews.into_iter().map(preview_from_wire).collect())
            }
            _ => Err(ClientError::Malformed(
                "expected the widgets' previews".into(),
            )),
        }
    }

    /// Places a new widget of `provider` and returns it, waiting at most `timeout`, which
    /// includes the user setting the widget up when its app asks them to.
    pub fn add_widget(&mut self, provider: &str, timeout: Duration) -> Result<Widget, ClientError> {
        self.add_widget_to_stack(provider, 0, timeout)
    }

    /// Places a new widget of `provider` as [`add_widget`](Self::add_widget) does, in the
    /// widget stack of `stack_with` when it is above 0: the widget takes the stack's size and is
    /// the one it shows. A widget that cannot take that size is removed again, and the error
    /// says so.
    pub fn add_widget_to_stack(
        &mut self,
        provider: &str,
        stack_with: i32,
        timeout: Duration,
    ) -> Result<Widget, ClientError> {
        match self.exchange(
            request::Body::AddWidget(types::AddWidget {
                provider: provider.to_string(),
                stack_with,
            }),
            timeout,
        )? {
            response::Body::Widget(widget) => Ok(widget_from_wire(widget)),
            _ => Err(ClientError::Malformed("expected the placed widget".into())),
        }
    }

    /// Opens the setup of a placed widget again, as its app's window, and returns the widget
    /// once the user finishes it, waiting at most `timeout`. A setup the user leaves, or a
    /// widget that cannot be set up again, is an error with the reason.
    pub fn reconfigure_widget(
        &mut self,
        widget_id: i32,
        timeout: Duration,
    ) -> Result<Widget, ClientError> {
        match self.exchange(
            request::Body::ReconfigureWidget(types::ReconfigureWidget { widget_id }),
            timeout,
        )? {
            response::Body::Widget(widget) => Ok(widget_from_wire(widget)),
            _ => Err(ClientError::Malformed(
                "expected the widget set up again".into(),
            )),
        }
    }

    /// The widgets placed on the caller's desktop, and how many places the service keeps.
    pub fn widgets(&mut self) -> Result<(Vec<Widget>, u32), ClientError> {
        match self.exchange(
            request::Body::ListWidgets(types::ListWidgets {}),
            self.timeout(),
        )? {
            response::Body::Widgets(list) => Ok((
                list.widgets.into_iter().map(widget_from_wire).collect(),
                list.remembered,
            )),
            _ => Err(ClientError::Malformed("expected the placed widgets".into())),
        }
    }

    /// Remembers where a widget's window is and tells Android its size: `width` by `height`
    /// pixels on a monitor of `density_dpi`. A size of 0 only moves it.
    pub fn place_widget(
        &mut self,
        widget_id: i32,
        placement: Placement,
        width: u32,
        height: u32,
        density_dpi: u32,
    ) -> Result<(), ClientError> {
        self.done(request::Body::PlaceWidget(types::PlaceWidget {
            widget_id,
            placement: Some(placement_to_wire(placement)),
            width,
            height,
            density_dpi,
        }))
    }

    /// Makes `change` to the widget stack of `widget_id`. Every watch of the widgets hears the
    /// widgets whose placement changed placed anew.
    pub fn arrange_widget_stack(
        &mut self,
        widget_id: i32,
        change: widget_stacks::StackChange,
    ) -> Result<(), ClientError> {
        use widget_stacks::StackChange;
        let (change, other) = match change {
            StackChange::Join { onto } => (types::WidgetStackChange::Join, onto),
            StackChange::Show => (types::WidgetStackChange::Show, 0),
            StackChange::Move { to } => (
                types::WidgetStackChange::Move,
                i32::try_from(to).unwrap_or(i32::MAX),
            ),
            StackChange::TakeOut => (types::WidgetStackChange::TakeOut, 0),
            StackChange::Break => (types::WidgetStackChange::Break, 0),
        };
        self.done(request::Body::ArrangeWidgetStack(
            types::ArrangeWidgetStack {
                widget_id,
                change: change as i32,
                other,
            },
        ))
    }

    /// Watches the widgets of the caller's Android. The connection carries nothing else from
    /// here on, so the client is used up.
    pub fn watch_widgets(mut self) -> Result<WidgetStream, ClientError> {
        match self.exchange(
            request::Body::WatchWidgets(types::WatchWidgets {}),
            self.timeout(),
        )? {
            response::Body::Widgets(list) => Ok(WidgetStream {
                connection: self.0.into_connection(),
                current: list.widgets.into_iter().map(widget_from_wire).collect(),
                remembered: list.remembered,
            }),
            _ => Err(ClientError::Malformed(
                "expected the widgets there are now".into(),
            )),
        }
    }
}

/// The tasks of the caller's Android and every change to them, from
/// [`HostApiClient::watch_tasks`].
pub struct TaskStream {
    connection: Box<dyn Connection>,
    current: TaskList,
}

impl TaskStream {
    /// The tasks there were when the watch began.
    pub fn current(&self) -> &TaskList {
        &self.current
    }

    /// The next change, waiting at most `timeout`. `Ok(None)` means none came in time; an
    /// error means the watch has ended, and a new connection is needed for another.
    /// With [`UNTIL_CLOSED`] it waits until a change comes, the watch ends or its closer is
    /// used.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<TaskEvent>, ClientError> {
        let deadline = wait_limit(timeout).and_then(|limit| Instant::now().checked_add(limit));
        loop {
            let remaining =
                deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            let frame = match self.connection.recv(remaining) {
                Ok(frame) => frame,
                Err(TransportError::Timeout) => return Ok(None),
                Err(error) => return Err(ClientError::Transport(error)),
            };
            match decode(&frame) {
                Ok(Envelope {
                    body: Some(Body::TaskEvent(event)),
                }) => match event_from_wire(event) {
                    Some(event) => return Ok(Some(event)),
                    // A kind of change this client does not know: a newer service told it
                    // something it can do nothing with.
                    None => continue,
                },
                Ok(_) => return Err(ClientError::Malformed("expected a task event".into())),
                Err(error) => return Err(ClientError::Malformed(error.to_string())),
            }
        }
    }
}

/// A connection that carries the clipboard between the host and the caller's Android, from
/// [`HostApiClient::watch_clipboard`].
pub struct ClipboardStream {
    connection: Box<dyn Connection>,
}

impl ClipboardStream {
    /// Says that the host's clipboard got `text`. Nothing is awaited. An error means the
    /// connection has ended, and a new one is needed.
    pub fn send(&mut self, text: &str) -> Result<(), ClientError> {
        send(
            &mut *self.connection,
            Body::ClipboardText(types::ClipboardText {
                text: text.to_string(),
            }),
        )
        .map_err(ClientError::Transport)
    }

    /// Says that the host's clipboard got an image, as PNG. Nothing is awaited. A PNG that may
    /// not cross (longer than [`MAX_IMAGE_BYTES`](crate::clipboard::MAX_IMAGE_BYTES), or not a
    /// PNG) is refused here and nothing is sent. An error of the transport means the connection
    /// has ended, and a new one is needed.
    pub fn send_image(&mut self, png: &[u8]) -> Result<(), ClientError> {
        crate::clipboard::check_image(png).map_err(ClientError::Malformed)?;
        send(
            &mut *self.connection,
            Body::ClipboardImage(types::ClipboardImage { png: png.to_vec() }),
        )
        .map_err(ClientError::Transport)
    }

    /// The next text the caller's Android copied, waiting at most `timeout`; images it copied
    /// meanwhile are passed over. `Ok(None)` means none came in time; an error means the
    /// connection has ended.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<String>, ClientError> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next_clip(left)? {
                Some(Clip::Text(text)) => return Ok(Some(text)),
                Some(Clip::Image(_)) if !left.is_zero() => continue,
                _ => return Ok(None),
            }
        }
    }

    /// The next text or image the caller's Android copied, waiting at most `timeout`.
    /// `Ok(None)` means none came in time; an error means the connection has ended.
    pub fn next_clip(&mut self, timeout: Duration) -> Result<Option<Clip>, ClientError> {
        let frame = match self.connection.recv(wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(None),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::ClipboardText(clip)),
            }) => Ok(Some(Clip::Text(clip.text))),
            Ok(Envelope {
                body: Some(Body::ClipboardImage(image)),
            }) => Ok(Some(Clip::Image(image.png.into()))),
            Ok(_) => Err(ClientError::Malformed("expected a clip".into())),
            Err(error) => Err(ClientError::Malformed(error.to_string())),
        }
    }
}

/// A connection that carries the caller's game controllers to its Android, from
/// [`HostApiClient::watch_gamepads`].
pub struct GamepadStream {
    pub(crate) connection: Box<dyn Connection>,
}

impl GamepadStream {
    /// Passes a change to a controller on. Nothing is awaited. An error means the connection
    /// has ended, and a new one is needed.
    pub fn send(&mut self, event: &GamepadEvent) -> Result<(), ClientError> {
        send(
            &mut *self.connection,
            Body::GamepadEvent(gamepad_to_wire(event)),
        )
        .map_err(ClientError::Transport)
    }

    /// The next rumble effect an app in the caller's Android played, waiting at most
    /// `timeout`. `Ok(None)` means none came in time; an error means the connection has ended.
    /// What else the service sends (the user's choices, the Games page's test) is passed over;
    /// [`GamepadStream::receive`] gives everything.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<GamepadRumble>, ClientError> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.receive(left)? {
                None => return Ok(None),
                Some(crate::gamepads::FromService::Rumble(rumble)) => return Ok(Some(rumble)),
                Some(_) if left.is_zero() => return Ok(None),
                Some(_) => {}
            }
        }
    }
}

/// The app window settings an answer carries.
fn app_windows_report(body: response::Body) -> Result<Vec<AppWindowSettings>, ClientError> {
    match body {
        response::Body::AppWindowSettings(list) => Ok(list
            .apps
            .iter()
            .map(|app| AppWindowSettings::from_wire(&crate::GUEST_MODEL, app))
            .collect()),
        _ => Err(ClientError::Malformed(
            "expected the window settings of the apps".into(),
        )),
    }
}

/// What the apps of the caller's Android share, from [`HostApiClient::watch_shares`].
pub struct ShareStream {
    connection: Box<dyn Connection>,
}

impl ShareStream {
    /// The next share, checked, waiting at most `timeout`. `Ok(None)` means none came in
    /// time; an error means the connection has ended or the service sent something else.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<ShareRequest>, ClientError> {
        let frame = match self.connection.recv(wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(None),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::ShareOffer(offer)),
            }) => ShareRequest::from_host_api(offer)
                .map(Some)
                .map_err(ClientError::Malformed),
            Ok(_) => Err(ClientError::Malformed("expected a share".into())),
            Err(error) => Err(ClientError::Malformed(error.to_string())),
        }
    }
}

/// A task's accessibility tree, from [`HostApiClient::watch_accessibility`].
pub struct AccessibilityStream {
    connection: Box<dyn Connection>,
}

impl AccessibilityStream {
    /// The next tree, change or action result, waiting at most `timeout`. `Ok(None)` means
    /// nothing came in time; an error means the connection has ended. A tree that breaks the
    /// rules (too many nodes, say) is an error too, and the stream should be dropped.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<GuestAccessibility>, ClientError> {
        let frame = match self.connection.recv(wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(None),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::AccessibilityTree(tree)),
            }) => TreeUpdate::from_host_api(tree)
                .map(|tree| Some(GuestAccessibility::Tree(tree)))
                .map_err(ClientError::Malformed),
            Ok(Envelope {
                body: Some(Body::AccessibilityActionResult(result)),
            }) => Ok(Some(GuestAccessibility::ActionResult(
                ActionResult::from_host_api(result, crate::IDENTITY.guest),
            ))),
            Ok(Envelope {
                body: Some(Body::AccessibilityAnnouncement(announcement)),
            }) => Ok(Some(GuestAccessibility::Announcement(
                Announcement::from_host_api(announcement),
            ))),
            Ok(_) => Err(ClientError::Malformed(
                "expected an accessibility tree".into(),
            )),
            Err(error) => Err(ClientError::Malformed(error.to_string())),
        }
    }

    /// Asks for an action on a node; its result arrives through [`AccessibilityStream::next`].
    pub fn perform(&mut self, action: &ActionRequest) -> Result<(), ClientError> {
        send(
            &mut *self.connection,
            Body::AccessibilityAction(action.to_host_api()),
        )
        .map_err(ClientError::Transport)
    }

    /// Says whether a screen reader (or another client that follows the focus) listens for
    /// the window's events: while one does, Android sends the task's focus at once.
    pub fn set_listening(&mut self, listening: bool) -> Result<(), ClientError> {
        send(
            &mut *self.connection,
            Body::AccessibilityListening(types::AccessibilityListening { listening }),
        )
        .map_err(ClientError::Transport)
    }

    /// Follows this watch until `turn` says otherwise, `stop` comes, or `bell` is closed.
    ///
    /// A thread of the watch's own waits for what Android sends with no time limit, and rings
    /// `bell` with each. This thread sleeps on `bell` and nothing else: what the window has
    /// for Android (an action a client asked for, a screen reader that came or went, the task
    /// the window shows changing) rings it too. Each time it wakes it calls `turn` once with
    /// `None`, to send what the window has through the [`AccessibilitySender`], then once with
    /// each thing that came (an `Err` when the connection ended). `deadline` bounds a wait
    /// that has a time limit of its own, such as a read of the tree for one client; `None`
    /// waits with no limit. Nothing wakes it on a timer.
    ///
    /// Returns the first [`TreeTurn`] other than [`TreeTurn::Wait`], or [`TreeTurn::End`] on the stop or
    /// the bell closing. An error says the connection cannot be shared between the two
    /// threads.
    pub fn follow(
        mut self,
        stop: &Stop,
        bell: &Bell,
        mut deadline: impl FnMut() -> Option<Instant>,
        mut turn: impl FnMut(
            &mut AccessibilitySender,
            Option<Result<GuestAccessibility, ClientError>>,
        ) -> TreeTurn,
    ) -> Result<TreeTurn, ClientError> {
        let closer = self.connection.closer().map_err(ClientError::Transport)?;
        let mut sender = AccessibilitySender(StreamSender(dsx_api::client::stream_sender(
            &*self.connection,
        )?));
        let (events, came) = crate::queue::channel::<Result<GuestAccessibility, ClientError>>();
        came.ring(bell);
        let _closing = stop.close_on_stop(closer.clone());
        let _ringing = stop.close_on_stop(bell.closer());
        thread::scope(|scope| {
            let reading = thread::Builder::new()
                .name("dsa-accessibility-in".into())
                .spawn_scoped(scope, move || loop {
                    match self.next(UNTIL_CLOSED) {
                        Ok(None) => {}
                        Ok(Some(event)) => {
                            if events.send(Ok(event)).is_err() {
                                return;
                            }
                        }
                        Err(why) => {
                            let _ = events.send(Err(why));
                            return;
                        }
                    }
                });
            if let Err(why) = reading {
                return Err(ClientError::Malformed(format!(
                    "the watch's reader did not start: {why}"
                )));
            }
            let mut seen = 0;
            let ended = 'watching: loop {
                let next = turn(&mut sender, None);
                if next != TreeTurn::Wait {
                    break next;
                }
                for item in came.try_iter() {
                    let next = turn(&mut sender, Some(item));
                    if next != TreeTurn::Wait {
                        break 'watching next;
                    }
                }
                if stop.is_stopped() || !bell.wait_until(&mut seen, deadline()) {
                    break TreeTurn::End;
                }
            };
            // The reader ends with the connection.
            closer.close();
            Ok(ended)
        })
    }
}

/// What a watch of a tree does after one of [`AccessibilityStream::follow`]'s turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeTurn {
    /// Goes on: waits for what comes next.
    Wait,
    /// Ends this connection; the caller watches the tree again on a new one.
    Again,
    /// Ends the watch.
    End,
}

/// Sends on a watch of a tree from the thread that waits on its bell, while the watch's own
/// thread waits for what Android sends ([`AccessibilityStream::follow`]).
pub struct AccessibilitySender(StreamSender);

impl AccessibilitySender {
    /// Asks for an action on a node, as [`AccessibilityStream::perform`] does.
    pub fn perform(&mut self, action: &ActionRequest) -> Result<(), ClientError> {
        self.0.send(Body::AccessibilityAction(action.to_host_api()))
    }

    /// Says whether a screen reader listens, as [`AccessibilityStream::set_listening`] does.
    pub fn set_listening(&mut self, listening: bool) -> Result<(), ClientError> {
        self.0.send(Body::AccessibilityListening(
            types::AccessibilityListening { listening },
        ))
    }
}

/// A connection that watches the apps that run in the background in the caller's Android,
/// from [`HostApiClient::watch_background`], with the apps and sessions there were when it
/// started.
pub struct BackgroundStream {
    pub apps: Vec<BackgroundApp>,
    pub media: Vec<MediaSession>,
    connection: Box<dyn Connection>,
}

impl BackgroundStream {
    /// The next change, waiting at most `timeout`. `Ok(None)` means none came in time; an
    /// error means the connection has ended, and a new watch is needed.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<BackgroundEvent>, ClientError> {
        use types::background_app_event::Body as Event;
        let frame = match self.connection.recv(wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(None),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::BackgroundAppEvent(types::BackgroundAppEvent { body })),
            }) => match body {
                Some(Event::App(app)) => {
                    Ok(Some(BackgroundEvent::App(background_app_from_wire(app))))
                }
                Some(Event::AppRemoved(removed)) => Ok(Some(BackgroundEvent::AppRemoved {
                    package_name: removed.package_name,
                })),
                Some(Event::Media(session)) => {
                    Ok(Some(BackgroundEvent::Media(media_from_wire(session))))
                }
                Some(Event::MediaRemoved(removed)) => Ok(Some(BackgroundEvent::MediaRemoved {
                    package_name: removed.package_name,
                })),
                None => Err(ClientError::Malformed(
                    "an empty change to the apps that run in the background".into(),
                )),
            },
            Ok(_) => Err(ClientError::Malformed(
                "expected a change to the apps that run in the background".into(),
            )),
            Err(error) => Err(ClientError::Malformed(error.to_string())),
        }
    }
}

/// A connection that watches the notifications of the caller's Android, from
/// [`HostApiClient::watch_notifications`].
pub struct NotificationStream {
    connection: Box<dyn Connection>,
}

impl NotificationStream {
    /// The next change to the notifications, waiting at most `timeout`. `Ok(None)` means none
    /// came in time; an error means the connection has ended.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<NotificationEvent>, ClientError> {
        let frame = match self.connection.recv(wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(None),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::Notification(n)),
            }) => Ok(Some(NotificationEvent::posted(Notification {
                key: n.key,
                package_name: n.package_name,
                app_label: n.app_label,
                title: n.title,
                text: n.text,
                icon_png: n.icon_png,
                importance: n.importance,
                high_priority: n.high_priority,
                clearable: n.clearable,
                when_millis: n.when_millis,
                buttons: n
                    .buttons
                    .into_iter()
                    .map(|b| NotificationButton {
                        title: b.title,
                        reply: b.reply,
                        reply_label: b.reply_label,
                        reply_choices: b.reply_choices,
                        reply_choices_only: b.reply_choices_only,
                        semantic_action: b.semantic_action,
                    })
                    .collect(),
                progress: crate::notifications::Progress::of(
                    n.progress,
                    n.progress_max,
                    n.progress_indeterminate,
                ),
                app_icon_png: n.app_icon_png,
                sub_text: n.sub_text,
                alert_once: n.alert_once,
                group: n.group,
                group_title: n.group_title,
                picture_jpeg: n.picture_jpeg,
                icon_is_person: n.icon_is_person,
                ongoing: n.ongoing,
                silenced: n.silenced,
                category: n.category,
            }))),
            Ok(Envelope {
                body: Some(Body::NotificationRemoved(removed)),
            }) => Ok(Some(NotificationEvent::Removed { key: removed.key })),
            Ok(_) => Err(ClientError::Malformed("expected a notification".into())),
            Err(error) => Err(ClientError::Malformed(error.to_string())),
        }
    }
}

/// The state of the caller's Android and every change to it, and the saves of settings, from
/// [`HostApiClient::watch_status`].
pub type StatusStream = dsx_api::status::StatusStream<Dsa>;

/// Word of changes to the memory of the caller's Android, from
/// [`HostApiClient::watch_memory`].
pub struct MemoryStream {
    connection: Box<dyn Connection>,
}

impl MemoryStream {
    /// Waits at most `timeout` ([`UNTIL_CLOSED`]: with no limit) for word that the memory
    /// changed. `Ok(true)` when it came, `Ok(false)` when nothing came in time; an error means
    /// the connection has ended.
    pub fn next(&mut self, timeout: Duration) -> Result<bool, ClientError> {
        let frame = match self.connection.recv(wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(false),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::MemoryChanged(_)),
            }) => Ok(true),
            Ok(_) => Err(ClientError::Malformed(
                "expected word that the memory changed".into(),
            )),
            Err(error) => Err(ClientError::Malformed(error.to_string())),
        }
    }
}

/// The widgets of the caller's Android and every change to them, from
/// [`HostApiClient::watch_widgets`].
pub struct WidgetStream {
    connection: Box<dyn Connection>,
    current: Vec<Widget>,
    remembered: u32,
}

impl WidgetStream {
    /// The widgets there were when the watch began, with their placements.
    pub fn current(&self) -> &[Widget] {
        &self.current
    }

    /// How many widgets the service remembered a place for when the watch began.
    pub fn remembered(&self) -> u32 {
        self.remembered
    }

    /// The next change, waiting at most `timeout`. `Ok(None)` means none came in time; an
    /// error means the watch has ended.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<WidgetEvent>, ClientError> {
        let frame = match self.connection.recv(wait_limit(timeout)) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => return Ok(None),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        let event = match decode(&frame) {
            Ok(Envelope {
                body: Some(Body::WidgetEvent(event)),
            }) => event,
            Ok(_) => return Err(ClientError::Malformed("expected a widget event".into())),
            Err(error) => return Err(ClientError::Malformed(error.to_string())),
        };
        match event.body {
            Some(types::widget_event::Body::Placed(widget)) => {
                Ok(Some(WidgetEvent::Placed(widget_from_wire(widget))))
            }
            Some(types::widget_event::Body::Frame(frame)) => {
                Ok(Some(WidgetEvent::Frame(WidgetFrame {
                    widget_id: frame.widget_id,
                    width: frame.width,
                    height: frame.height,
                    png: frame.png,
                })))
            }
            Some(types::widget_event::Body::Removed(removed)) => Ok(Some(WidgetEvent::Removed {
                widget_id: removed.widget_id,
            })),
            None => Err(ClientError::Malformed("an empty widget event".into())),
        }
    }
}

fn background_app_from_wire(app: types::BackgroundApp) -> BackgroundApp {
    BackgroundApp {
        package_name: app.package_name,
        app_label: app.app_label,
        icon_png: app.icon_png,
        title: app.title,
        text: app.text,
        actions: app.actions,
    }
}

fn media_from_wire(session: types::MediaSession) -> MediaSession {
    let playback = match types::MediaPlayback::try_from(session.playback) {
        Ok(types::MediaPlayback::Playing) => Playback::Playing,
        Ok(types::MediaPlayback::Paused) => Playback::Paused,
        _ => Playback::Stopped,
    };
    MediaSession {
        package_name: session.package_name,
        app_label: session.app_label,
        title: session.title,
        artist: session.artist,
        album: session.album,
        art_png: session.art_png,
        playback,
        can_play: session.can_play,
        can_pause: session.can_pause,
        can_next: session.can_next,
        can_previous: session.can_previous,
    }
}

fn background_from_wire(list: types::BackgroundApps) -> (Vec<BackgroundApp>, Vec<MediaSession>) {
    (
        list.apps
            .into_iter()
            .map(background_app_from_wire)
            .collect(),
        list.media.into_iter().map(media_from_wire).collect(),
    )
}

/// A connection that carries input to the caller's Android, from
/// [`HostApiClient::stream_input`].
pub struct InputStream {
    connection: Box<dyn Connection>,
}

impl InputStream {
    /// Sends one pointer event. It returns once the event is on its way; nothing is
    /// awaited. An error means the connection has ended, and a new one is needed.
    pub fn send(&mut self, event: &PointerEvent) -> Result<(), ClientError> {
        send(&mut *self.connection, Body::PointerEvent(event.to_wire()))
            .map_err(ClientError::Transport)
    }

    /// Sends one key event, the same way as [`InputStream::send`].
    pub fn send_key(&mut self, event: &KeyEvent) -> Result<(), ClientError> {
        send(&mut *self.connection, Body::KeyEvent(event.to_wire())).map_err(ClientError::Transport)
    }

    /// Sends text composed or committed in a task's window, the same way as
    /// [`InputStream::send`].
    pub fn send_ime(&mut self, event: &ImeEvent) -> Result<(), ClientError> {
        send(&mut *self.connection, event.to_wire()).map_err(ClientError::Transport)
    }

    /// Sends one event of any kind.
    pub fn send_input(&mut self, event: &InputEvent) -> Result<(), ClientError> {
        match event {
            InputEvent::Pointer(event) => self.send(event),
            InputEvent::Key(event) => self.send_key(event),
            InputEvent::Ime(event) => self.send_ime(event),
            InputEvent::Capture(event) => {
                send(&mut *self.connection, event.to_wire()).map_err(ClientError::Transport)
            }
        }
    }
}

#[cfg(test)]
mod task_event_tests {
    use super::*;
    use dsx_api::tasks::event_to_wire;

    #[test]
    fn fr7_an_app_that_was_opened_reaches_the_window_manager_as_it_was_said() {
        let launched = TaskEvent::Launched {
            package_name: "com.example.clock".into(),
        };
        assert_eq!(
            event_from_wire(event_to_wire(launched.clone())),
            Some(launched)
        );
    }
}
