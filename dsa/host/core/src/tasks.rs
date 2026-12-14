//! The guest's app tasks as the host knows them.
//!
//! The agent in the guest reports each app task the host shows as a window (`TaskUpdated`,
//! `TaskRemoved`) and the name and icon of each app it has a task of (`AppInfo`), and the
//! hwcomposer reports where each task's frames arrive on the graphics stream
//! (`TaskFrames`). The session keeps the latest of these in a [`TaskTable`]
//! and hands every change on as a [`TaskEvent`], so a compositor that connects late starts
//! from the tasks that exist now rather than from nothing.
//!
//! A task as its window knows it (its bounds, what its window shows, the requests the window
//! code makes of it, and how they are folded) is the shared core's (`dsx_window::tasks`) and
//! is re-exported here under its old path. What is the guest's own stays here: its apps, their
//! shortcuts and native code, and the table the session keeps.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::native_abi::NativeLibraries;

pub use dsx_window::tasks::{
    coalesce, AppSettingsPage, Bounds, DensityCaption, FullScreenRequest, OverlayWindow,
    StatusBarAppearance, Task, TaskOrientation, TaskRequest, OVERLAY_ID_BASE,
};

/// The name and launcher icon of an app the guest has a task of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppInfo {
    pub package_name: String,
    /// The app's own name, as a launcher shows it.
    pub label: String,
    /// The app's launcher icon as a PNG image; empty when the guest gave none.
    pub icon_png: Vec<u8>,
    /// The installed version, as Android's package manager reports it. Empty for an app that
    /// only has a task, since a task says nothing of it.
    pub version_name: String,
    pub version_code: i64,
    /// When the app was first installed and last updated, in milliseconds since the Unix
    /// epoch; 0 when unknown.
    pub first_install_time_ms: u64,
    pub last_update_time_ms: u64,
    /// Whether the app is part of the Android image, which cannot be uninstalled.
    pub system_app: bool,
    /// The storage the app takes, in bytes: its code, its data and its cache.
    pub app_bytes: u64,
    pub data_bytes: u64,
    pub cache_bytes: u64,
    /// The ABI the app's native code runs as, such as `x86_64` or `arm64-v8a`; empty for an
    /// app without native code, and for an app that only has a task.
    pub primary_abi: String,
    /// The native libraries the app's APKs on the device hold, base and splits together.
    pub native_libraries: NativeLibraries,
    /// The icon a window's title bar shows: an adaptive icon's foreground layer alone, as a
    /// PNG image; empty for an app whose icon is not adaptive, which shows `icon_png` there.
    pub caption_icon_png: Vec<u8>,
    /// Whether the app supports several windows at once, so its windows offer New window.
    pub multiple_windows: bool,
    /// How far the app may elevate to root, as the service's list of installed apps reports
    /// it: `off`, `ask` or `remember`, or `unavailable` while root elevation is off for the
    /// computer. Empty where nothing reported it, as for an app that only has a task.
    pub root: String,
    /// The app's launcher shortcuts, in the list of installed apps: the static and dynamic
    /// ones in rank order, then the pinned ones. Empty for an app that only has a task.
    pub shortcuts: Vec<AppShortcut>,
    /// The user ID the app shares with other apps (its manifest's `android:sharedUserId`), in
    /// the list of installed apps. Apps with the same value run under one Android uid, so root
    /// elevation treats them as one group and the settings apps show them together. Empty for
    /// an app with a user ID of its own, and for an app that only has a task.
    pub shared_user_id: String,
    /// Whether the app says it is a game (Android's `ApplicationInfo.category` is
    /// `CATEGORY_GAME`, or the older `android:isGame`), in the list of installed apps. The
    /// Games page always lists games, first.
    /// False for an app that only has a task.
    pub game: bool,
}

/// One of an app's launcher shortcuts in Android (`ShortcutManager`): a static one from its
/// manifest, a dynamic one it published, or one pinned at its request. The host shows the
/// static and dynamic ones as tasks of the app's jump list, Dock menu or desktop entry, and a
/// pinned one as a desktop shortcut.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppShortcut {
    /// Unique within its app.
    pub id: String,
    pub short_label: String,
    /// Empty when the app gave none.
    pub long_label: String,
    /// A square PNG image; empty when the shortcut has none, and the app's icon stands in.
    pub icon_png: Vec<u8>,
    /// Lowest first.
    pub rank: u32,
    pub manifest: bool,
    pub dynamic: bool,
    pub pinned: bool,
}

impl AppShortcut {
    /// Whether the app's jump list (Dock menu, desktop entry actions) shows it: a static or
    /// dynamic shortcut, not one that is only pinned.
    pub fn in_jump_list(&self) -> bool {
        self.manifest || self.dynamic
    }

    /// The name to show: the short label, else the long one, else the ID.
    pub fn label(&self) -> &str {
        [&self.short_label, &self.long_label, &self.id]
            .into_iter()
            .map(|label| label.trim())
            .find(|label| !label.is_empty())
            .unwrap_or("")
    }
}

/// The shortcuts of `shortcuts` an app's jump list shows, in the order it shows them: the
/// static and dynamic ones by rank, at most [`MAX_JUMP_LIST_TASKS`], each ID once.
pub fn jump_list_shortcuts(shortcuts: &[AppShortcut]) -> Vec<&AppShortcut> {
    let mut listed: Vec<&AppShortcut> = shortcuts
        .iter()
        .filter(|shortcut| shortcut.in_jump_list() && is_valid_shortcut_id(&shortcut.id))
        .collect();
    listed.sort_by_key(|shortcut| (!shortcut.manifest, shortcut.rank));
    let mut seen = std::collections::BTreeSet::new();
    listed.retain(|shortcut| seen.insert(shortcut.id.as_str()));
    listed.truncate(MAX_JUMP_LIST_TASKS);
    listed
}

/// The most shortcuts of an app a jump list shows. Android lets an app publish a few more,
/// but a launcher shows about this many, and the taskbar's menu would outgrow the screen.
pub const MAX_JUMP_LIST_TASKS: usize = 10;

/// The most shortcuts the table keeps of one app. Android caps the static and dynamic ones
/// far lower; the rest are pinned ones, and a guest that reports more is broken or hostile.
pub const MAX_SHORTCUTS: usize = 64;

/// The largest shortcut icon the table keeps, in bytes; a larger one is dropped and the
/// shortcut shows the app's icon.
pub const MAX_SHORTCUT_ICON_BYTES: usize = 256 * 1024;

/// Whether `id` can name a shortcut on a command line and in a file: not empty, at most 256
/// characters, and no control characters. Android takes any string as an ID; one that is not
/// this is left out of the jump list rather than passed to a shell.
pub fn is_valid_shortcut_id(id: &str) -> bool {
    !id.is_empty() && id.chars().count() <= 256 && !id.chars().any(char::is_control)
}

/// An app's request to put one of its shortcuts on the desktop (`requestPinShortcut`). The
/// window manager asks the user and answers with [`TaskRequest::AnswerPinShortcut`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PinShortcutRequest {
    pub request_id: u32,
    pub package_name: String,
    /// The app's own name, for the question.
    pub app_label: String,
    pub shortcut: AppShortcut,
}

/// The task of `package` that input meant for the app as a whole goes to (`dsa tap`,
/// `dsa key`): the one that holds the input focus in the guest, else the newest, whose ID is
/// the highest. `None` when the app has no task.
pub fn app_task<'a>(tasks: impl IntoIterator<Item = &'a Task>, package: &str) -> Option<&'a Task> {
    let tasks: Vec<&Task> = tasks
        .into_iter()
        .filter(|task| task.package_name == package)
        .collect();
    let newest = tasks.iter().copied().max_by_key(|task| task.task_id);
    tasks.iter().copied().find(|task| task.focused).or(newest)
}

/// The name an app goes by: its label without the spaces around it, or its package when it has
/// none.
pub fn app_name<'a>(label: &'a str, package: &'a str) -> &'a str {
    let label = label.trim();
    if label.is_empty() {
        package
    } else {
        label
    }
}

impl PinShortcutRequest {
    /// The app's name for the question: its label, or its package when it has none.
    pub fn app_name(&self) -> &str {
        app_name(&self.app_label, &self.package_name)
    }
}

impl AppInfo {
    /// The name the app goes by: its label, or its package when it has none.
    pub fn display_name(&self) -> &str {
        app_name(&self.label, &self.package_name)
    }

    /// The storage the app takes in all, in bytes.
    pub fn total_bytes(&self) -> u64 {
        self.app_bytes
            .saturating_add(self.data_bytes)
            .saturating_add(self.cache_bytes)
    }
}

/// A change to the guest's tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEvent {
    /// A task appeared, or something its window shows changed. It carries the whole task.
    Updated(Task),
    /// The task ended.
    Removed { task_id: i32 },
    /// The task's frames now arrive on the graphics stream as posts to `display_id`.
    Frames { task_id: i32, display_id: u32 },
    /// The name or icon of an app changed, or the app is about to have its first task.
    App(AppInfo),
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
    Installed(Vec<AppInfo>),
    /// An app asks for one of its shortcuts on the desktop. Like the cursor it is passed on as
    /// it comes and is not part of the tasks a late watcher starts from.
    PinShortcut(PinShortcutRequest),
    /// A view of the task's app holds pointer capture now (`captured`), or no longer does. The
    /// task's window holds the pointer for it while it is the active window. A task holding it
    /// is part of the tasks a late watcher starts from, so a window manager that starts again
    /// knows it.
    PointerCapture { task_id: i32, captured: bool },
    /// Keys `dsa key` presses in the task's window, or releases: the window runs them through
    /// its app's key map as the keyboard's keys. Passed on as it comes, and not part of the
    /// tasks a late watcher starts from.
    WindowKeys(crate::keys::WindowKeys),
    /// The app was asked to open (`dsa launch`, the APK Installer, a shortcut). Android brings
    /// a task the app has forward rather than starting one, which no other event says, so the
    /// window manager hears this to open a window of the app's that never showed. Like the
    /// cursor it is passed on as it comes and is not part of the tasks a late watcher starts
    /// from.
    Launched { package_name: String },
}

impl TaskEvent {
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

/// The guest's tasks as they are now, and every change to them from then on.
pub struct TaskWatch {
    /// The events that bring an empty list of tasks to the current one.
    pub current: Vec<TaskEvent>,
    /// The changes after `current`, in order.
    pub events: crate::queue::Receiver<TaskEvent>,
}

/// Why a [`TaskRequest`] was not carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskRequestError {
    /// The Android is not running, so there is nothing to act on; the detail says so in
    /// words a person can act on.
    NotRunning(String),
    /// The request could not be delivered; the detail says why.
    Failed(String),
}

impl fmt::Display for TaskRequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TaskRequestError::NotRunning(why) | TaskRequestError::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for TaskRequestError {}

/// The most tasks the table keeps. A guest that reports more is broken or hostile; the
/// tasks past this are dropped rather than allowed to grow the host's memory without end.
pub const MAX_TASKS: usize = 1024;

/// The most apps the table keeps a name and icon for, for the same reason.
pub const MAX_APPS: usize = MAX_TASKS;

/// The largest icon the table keeps, in bytes. A launcher icon of 256 pixels on a side is far
/// smaller; a larger one is dropped and the app keeps its name.
pub const MAX_ICON_BYTES: usize = 1024 * 1024;

/// The most installed apps the table keeps, for the same reason as [`MAX_TASKS`].
pub const MAX_INSTALLED_APPS: usize = 4096;

/// The most bytes of icons the installed apps keep in all. The icons past it are dropped and
/// their apps keep their names, so a guest cannot fill the host's memory with icons.
pub const MAX_INSTALLED_ICON_BYTES: usize = 64 * 1024 * 1024;

/// `app` as the table keeps it: an icon larger than [`MAX_ICON_BYTES`] is dropped, and an
/// empty name is the package's.
fn kept(app: &AppInfo) -> AppInfo {
    let mut app = app.clone();
    if app.icon_png.len() > MAX_ICON_BYTES {
        app.icon_png.clear();
    }
    if app.label.trim().is_empty() {
        app.label = app.package_name.clone();
    }
    app
}

/// `shortcuts` as the table keeps them: at most [`MAX_SHORTCUTS`], each ID once, with no icon
/// past [`MAX_SHORTCUT_ICON_BYTES`] and none without an ID.
fn kept_shortcuts(shortcuts: Vec<AppShortcut>) -> Vec<AppShortcut> {
    let mut seen = std::collections::BTreeSet::new();
    shortcuts
        .into_iter()
        .filter(|shortcut| !shortcut.id.is_empty() && seen.insert(shortcut.id.clone()))
        .take(MAX_SHORTCUTS)
        .map(|mut shortcut| {
            if shortcut.icon_png.len() > MAX_SHORTCUT_ICON_BYTES {
                shortcut.icon_png.clear();
            }
            shortcut
        })
        .collect()
}

/// `apps` in package order, each package once, within [`MAX_INSTALLED_APPS`] and
/// [`MAX_INSTALLED_ICON_BYTES`].
fn installed_list(apps: &[AppInfo]) -> Vec<AppInfo> {
    let mut by_package = BTreeMap::new();
    for app in apps {
        if app.package_name.is_empty() {
            continue;
        }
        if by_package.len() >= MAX_INSTALLED_APPS && !by_package.contains_key(&app.package_name) {
            continue;
        }
        by_package.insert(app.package_name.clone(), kept(app));
    }
    let mut icon_bytes = 0usize;
    by_package
        .into_values()
        .map(|mut app| {
            icon_bytes += app.icon_png.len();
            if icon_bytes > MAX_INSTALLED_ICON_BYTES {
                icon_bytes -= app.icon_png.len();
                app.icon_png.clear();
            }
            app
        })
        .collect()
}

/// The latest state of each task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskTable {
    tasks: BTreeMap<i32, Task>,
    frames: BTreeMap<i32, u32>,
    /// The display each task posted to when the agent that reported it went away. The
    /// hwcomposer, not the agent, made those pairings and keeps posting to them, and it says
    /// nothing again for a task that outlived the agent. So a task the next agent reports
    /// again takes its display back from here.
    kept_frames: BTreeMap<i32, u32>,
    /// The name and icon of each app, by package. An app is forgotten when its last task
    /// ends; the guest describes it again before its next task.
    apps: BTreeMap<String, AppInfo>,
    /// Where the cursor of each task's focused editor last was, so a cursor that did not
    /// move is not passed on again.
    cursors: BTreeMap<i32, crate::ime::ImeCursor>,
    /// The editor last focused in each task, so a description that did not change is not
    /// passed on again.
    editors: BTreeMap<i32, crate::ime::ImeEditor>,
    /// The tasks a view of whose app holds pointer capture.
    captures: BTreeSet<i32>,
    /// The apps installed in the guest that a launcher lists, once the guest has said which.
    /// They stay while the guest is stopped, because its apps stay installed.
    installed: Option<Vec<AppInfo>>,
    /// The name and icon of each installed app the guest described, by package, until the
    /// list that names it arrives.
    described: BTreeMap<String, AppInfo>,
    /// The launcher shortcuts of each app, by package, as the guest last gave them. They come
    /// apart from the app's description, and the list of installed apps carries them.
    shortcuts: BTreeMap<String, Vec<AppShortcut>>,
}

impl TaskTable {
    pub fn new() -> TaskTable {
        TaskTable::default()
    }

    /// Records `event`. Returns false when the event changes nothing, or when it would take
    /// the table past [`MAX_TASKS`] and was dropped.
    pub fn apply(&mut self, event: &TaskEvent) -> bool {
        match event {
            TaskEvent::Updated(task) => {
                if self.tasks.get(&task.task_id) == Some(task) {
                    return false;
                }
                if !self.knows(task.task_id) && self.len() >= MAX_TASKS {
                    return false;
                }
                self.tasks.insert(task.task_id, task.clone());
                true
            }
            TaskEvent::Removed { task_id } => {
                let removed = self.tasks.remove(task_id);
                let had_frames = self.frames.remove(task_id).is_some();
                self.cursors.remove(task_id);
                self.editors.remove(task_id);
                self.captures.remove(task_id);
                if let Some(task) = &removed {
                    let package = &task.package_name;
                    if !self.tasks.values().any(|t| &t.package_name == package) {
                        self.apps.remove(package);
                    }
                }
                removed.is_some() || had_frames
            }
            TaskEvent::App(app) => {
                let mut app = app.clone();
                if app.icon_png.len() > MAX_ICON_BYTES {
                    app.icon_png.clear();
                }
                if self.apps.get(&app.package_name) == Some(&app) {
                    return false;
                }
                if !self.apps.contains_key(&app.package_name) && self.apps.len() >= MAX_APPS {
                    return false;
                }
                self.apps.insert(app.package_name.clone(), app);
                true
            }
            TaskEvent::Frames {
                task_id,
                display_id,
            } => {
                if self.frames.get(task_id) == Some(display_id) {
                    return false;
                }
                if !self.knows(*task_id) && self.len() >= MAX_TASKS {
                    return false;
                }
                // A display carries one task's frames at a time: a kept pairing of the
                // display, or of the task, is out of date now.
                self.kept_frames.retain(|kept_task, kept_display| {
                    kept_task != task_id && kept_display != display_id
                });
                self.frames.insert(*task_id, *display_id);
                true
            }
            TaskEvent::ImeCursor { task_id, cursor } => {
                // Only for a task there is a window of.
                if !self.knows(*task_id) || self.cursors.get(task_id) == Some(cursor) {
                    return false;
                }
                self.cursors.insert(*task_id, *cursor);
                true
            }
            TaskEvent::ImeEditor { task_id, editor } => {
                // Only for a task there is a window of.
                if !self.knows(*task_id) || self.editors.get(task_id) == Some(editor) {
                    return false;
                }
                self.editors.insert(*task_id, editor.clone());
                true
            }
            TaskEvent::PointerCapture { task_id, captured } => {
                // Only for a task there is a window of; a task holds it or not.
                if !self.knows(*task_id) {
                    return false;
                }
                if *captured {
                    self.captures.insert(*task_id)
                } else {
                    self.captures.remove(task_id)
                }
            }
            TaskEvent::Installed(apps) => {
                let list = installed_list(apps);
                if self.installed.as_ref() == Some(&list) {
                    return false;
                }
                self.installed = Some(list);
                true
            }
            // Passed on as it comes; nothing of it is kept.
            TaskEvent::PinShortcut(request) => !request.package_name.is_empty(),
            // Passed on as it comes, for a task the guest has; nothing of it is kept.
            TaskEvent::WindowKeys(keys) => {
                self.tasks.contains_key(&keys.task_id) && !keys.key_codes.is_empty()
            }
            // Passed on as it comes; nothing of it is kept.
            TaskEvent::Launched { package_name } => !package_name.is_empty(),
        }
    }

    /// Records the shortcuts the guest gave `package`, and returns the list of installed
    /// apps that carries them, when the app is in it and they changed. Past
    /// [`MAX_SHORTCUTS`] the rest are dropped, and so is an icon past
    /// [`MAX_SHORTCUT_ICON_BYTES`].
    pub fn shortcuts_event(
        &mut self,
        package: &str,
        shortcuts: Vec<AppShortcut>,
    ) -> Option<TaskEvent> {
        if package.is_empty() {
            return None;
        }
        let shortcuts = kept_shortcuts(shortcuts);
        if shortcuts.is_empty() {
            self.shortcuts.remove(package);
        } else {
            if !self.shortcuts.contains_key(package) && self.shortcuts.len() >= MAX_INSTALLED_APPS {
                return None;
            }
            self.shortcuts
                .insert(package.to_string(), shortcuts.clone());
        }
        if let Some(app) = self.described.get_mut(package) {
            app.shortcuts = shortcuts.clone();
        }
        let installed = self.installed.as_ref()?;
        let app = installed.iter().find(|app| app.package_name == package)?;
        if app.shortcuts == shortcuts {
            return None;
        }
        let apps: Vec<AppInfo> = installed
            .iter()
            .map(|app| {
                let mut app = app.clone();
                if app.package_name == package {
                    app.shortcuts = shortcuts.clone();
                }
                app
            })
            .collect();
        Some(TaskEvent::Installed(apps))
    }

    /// Records the name and icon the guest gave an installed app, for the list that names it
    /// next ([`TaskTable::installed_event`]). A guest that describes more than
    /// [`MAX_INSTALLED_APPS`] apps without listing them has the rest dropped.
    pub fn describe_installed(&mut self, app: &AppInfo) {
        if app.package_name.is_empty() {
            return;
        }
        if self.described.len() >= MAX_INSTALLED_APPS
            && !self.described.contains_key(&app.package_name)
        {
            return;
        }
        self.described.insert(app.package_name.clone(), kept(app));
    }

    /// The change that makes `packages` the installed apps, each with the name and icon the
    /// guest last gave it. A package the guest never described goes under its own name with no
    /// icon. Apply it to record it.
    pub fn installed_event(&mut self, packages: &[String]) -> TaskEvent {
        let previous: BTreeMap<&str, &AppInfo> = self
            .installed
            .iter()
            .flatten()
            .map(|app| (app.package_name.as_str(), app))
            .collect();
        let apps: Vec<AppInfo> = packages
            .iter()
            .map(|package| {
                self.described
                    .get(package)
                    .or_else(|| previous.get(package.as_str()).copied())
                    .cloned()
                    .unwrap_or_else(|| AppInfo {
                        package_name: package.clone(),
                        label: package.clone(),
                        icon_png: Vec::new(),
                        ..Default::default()
                    })
            })
            .map(|mut app| {
                app.shortcuts = self
                    .shortcuts
                    .get(&app.package_name)
                    .cloned()
                    .unwrap_or_default();
                app
            })
            .collect();
        self.described
            .retain(|package, _| packages.iter().any(|named| named == package));
        // An app that is gone takes its shortcuts with it.
        self.shortcuts
            .retain(|package, _| packages.iter().any(|named| named == package));
        TaskEvent::Installed(installed_list(&apps))
    }

    /// Takes `apps` as the installed apps while the guest has not listed its own yet, and
    /// returns the event that says so. The host keeps the last list it saw, so the apps can be
    /// shown and set up before Android starts, even after the host restarted. The guest's own
    /// list always wins: once it has listed its apps, a kept list changes nothing. An empty
    /// list is no list: the apps stay unknown.
    pub fn remember_installed(&mut self, apps: &[AppInfo]) -> Option<TaskEvent> {
        if self.installed.is_some() || apps.is_empty() {
            return None;
        }
        let list = installed_list(apps);
        self.installed = Some(list.clone());
        Some(TaskEvent::Installed(list))
    }

    /// The apps installed in the guest that a launcher lists, in package order; `None` until
    /// the guest has said which.
    pub fn installed(&self) -> Option<Vec<AppInfo>> {
        self.installed.clone()
    }

    /// Whether the table has heard of `task_id`, from the agent or from the hwcomposer.
    pub fn knows(&self, task_id: i32) -> bool {
        self.tasks.contains_key(&task_id) || self.frames.contains_key(&task_id)
    }

    /// Whether the guest has reported the task (or overlay) `task_id` and not ended it.
    pub fn has_task(&self, task_id: i32) -> bool {
        self.tasks.contains_key(&task_id)
    }

    /// How many tasks the table has heard of.
    pub fn len(&self) -> usize {
        self.tasks.len()
            + self
                .frames
                .keys()
                .filter(|task_id| !self.tasks.contains_key(task_id))
                .count()
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && self.frames.is_empty()
    }

    /// The tasks the agent has described, in task ID order.
    pub fn tasks(&self) -> Vec<Task> {
        self.tasks.values().cloned().collect()
    }

    /// Each task's display, in task ID order.
    pub fn frames(&self) -> Vec<(i32, u32)> {
        self.frames
            .iter()
            .map(|(task_id, display_id)| (*task_id, *display_id))
            .collect()
    }

    /// The name and icon of each app the table knows, in package order.
    pub fn apps(&self) -> Vec<AppInfo> {
        self.apps.values().cloned().collect()
    }

    /// The events that bring an empty table to this one: the installed apps when they are
    /// known, then every app, then every task, then every pairing of a task with its display,
    /// then every task that holds pointer capture.
    pub fn snapshot(&self) -> Vec<TaskEvent> {
        let installed = self.installed.clone().map(TaskEvent::Installed);
        let apps = installed
            .into_iter()
            .chain(self.apps.values().cloned().map(TaskEvent::App));
        let tasks = self.tasks.values().cloned().map(TaskEvent::Updated);
        let frames = self
            .frames
            .iter()
            .map(|(task_id, display_id)| TaskEvent::Frames {
                task_id: *task_id,
                display_id: *display_id,
            });
        let captures = self
            .captures
            .iter()
            .map(|task_id| TaskEvent::PointerCapture {
                task_id: *task_id,
                captured: true,
            });
        apps.chain(tasks).chain(frames).chain(captures).collect()
    }

    /// Forgets every task, and returns the removals that say so. The installed apps stay:
    /// they are still installed while the guest is stopped.
    pub fn clear(&mut self) -> Vec<TaskEvent> {
        let mut ids: Vec<i32> = self
            .tasks
            .keys()
            .chain(self.frames.keys())
            .copied()
            .collect();
        ids.sort_unstable();
        ids.dedup();
        self.tasks.clear();
        self.frames.clear();
        self.kept_frames.clear();
        self.apps.clear();
        self.cursors.clear();
        self.captures.clear();
        ids.into_iter()
            .map(|task_id| TaskEvent::Removed { task_id })
            .collect()
    }

    /// Forgets every task because the agent that reported them went away, and returns the
    /// removals that say so. The guest's hwcomposer is still there and still posts each task
    /// to its display, so the pairings are kept aside: a task the next agent reports again
    /// gets its display back through [`TaskTable::restore_frames`].
    pub fn clear_reported(&mut self) -> Vec<TaskEvent> {
        let frames = std::mem::take(&mut self.frames);
        let removed = self.clear();
        self.kept_frames = frames;
        removed
    }

    /// When `task_id` is a task the agent reported again after the last agent went away,
    /// gives it back the display it posted to then, and returns the event that says so.
    pub fn restore_frames(&mut self, task_id: i32) -> Option<TaskEvent> {
        if !self.tasks.contains_key(&task_id) || self.frames.contains_key(&task_id) {
            return None;
        }
        let display_id = self.kept_frames.remove(&task_id)?;
        self.frames.insert(task_id, display_id);
        Some(TaskEvent::Frames {
            task_id,
            display_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::PinShortcutRequest;

    #[test]
    fn fr7_the_pin_question_names_the_app_by_its_trimmed_label_else_its_package() {
        let request = |label: &str| PinShortcutRequest {
            package_name: "com.example.chat".into(),
            app_label: label.into(),
            ..PinShortcutRequest::default()
        };
        assert_eq!(request("  Chat ").app_name(), "Chat");
        assert_eq!(request("   ").app_name(), "com.example.chat");
        assert_eq!(request("").app_name(), "com.example.chat");
    }

    use super::*;

    #[test]
    fn an_app_without_a_label_goes_by_its_package() {
        assert_eq!(app_name(" Chat ", "com.example.chat"), "Chat");
        assert_eq!(app_name("", "com.example.chat"), "com.example.chat");
        assert_eq!(app_name("  ", "com.example.chat"), "com.example.chat");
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

    #[test]
    fn fr3_the_table_keeps_only_the_latest_state_of_each_task() {
        let mut table = TaskTable::new();
        assert!(table.apply(&TaskEvent::Updated(task(7, "Clock"))));
        assert!(table.apply(&TaskEvent::Updated(task(7, "Alarm"))));
        assert!(!table.apply(&TaskEvent::Updated(task(7, "Alarm"))));
        assert!(table.apply(&TaskEvent::Frames {
            task_id: 7,
            display_id: 3
        }));
        assert_eq!(
            table.snapshot(),
            vec![
                TaskEvent::Updated(task(7, "Alarm")),
                TaskEvent::Frames {
                    task_id: 7,
                    display_id: 3
                }
            ]
        );
        assert!(table.apply(&TaskEvent::Removed { task_id: 7 }));
        assert!(table.is_empty());
        assert!(!table.apply(&TaskEvent::Removed { task_id: 7 }));
    }

    #[test]
    fn fr3_frames_may_arrive_before_the_task_they_belong_to() {
        let mut table = TaskTable::new();
        table.apply(&TaskEvent::Frames {
            task_id: 9,
            display_id: 4,
        });
        assert!(table.knows(9));
        assert_eq!(table.len(), 1);
        table.apply(&TaskEvent::Updated(task(9, "Maps")));
        assert_eq!(table.len(), 1);
        assert_eq!(table.frames(), vec![(9, 4)]);
    }

    #[test]
    fn fr3_clearing_the_table_removes_every_task_it_knew() {
        let mut table = TaskTable::new();
        table.apply(&TaskEvent::Updated(task(2, "a")));
        table.apply(&TaskEvent::Frames {
            task_id: 2,
            display_id: 1,
        });
        table.apply(&TaskEvent::Frames {
            task_id: 5,
            display_id: 2,
        });
        assert_eq!(
            table.clear(),
            vec![
                TaskEvent::Removed { task_id: 2 },
                TaskEvent::Removed { task_id: 5 }
            ]
        );
        assert!(table.is_empty());
    }

    #[test]
    fn fr3_a_task_that_outlives_its_agent_gets_its_display_back() {
        // The agent died (an ANR) while the hwcomposer kept posting task 128 to display 2,
        // and announces that pairing only once.
        let mut table = TaskTable::new();
        table.apply(&TaskEvent::Updated(task(128, "ONE store")));
        table.apply(&TaskEvent::Frames {
            task_id: 128,
            display_id: 2,
        });
        assert_eq!(
            table.clear_reported(),
            vec![TaskEvent::Removed { task_id: 128 }]
        );
        assert!(table.frames().is_empty());
        assert_eq!(table.restore_frames(128), None);
        // The next agent reports the task again: its window gets its frames again.
        table.apply(&TaskEvent::Updated(task(128, "ONE store")));
        assert_eq!(
            table.restore_frames(128),
            Some(TaskEvent::Frames {
                task_id: 128,
                display_id: 2
            })
        );
        assert_eq!(table.frames(), vec![(128, 2)]);
        assert_eq!(table.restore_frames(128), None);
    }

    #[test]
    fn fr3_a_kept_display_goes_to_the_task_the_hwcomposer_names_next() {
        let mut table = TaskTable::new();
        table.apply(&TaskEvent::Updated(task(5, "a")));
        table.apply(&TaskEvent::Frames {
            task_id: 5,
            display_id: 1,
        });
        table.clear_reported();
        // Task 5 ended with the agent; the hwcomposer gives display 1 to a new task.
        table.apply(&TaskEvent::Frames {
            task_id: 6,
            display_id: 1,
        });
        table.apply(&TaskEvent::Updated(task(5, "a")));
        assert_eq!(table.restore_frames(5), None);
        assert_eq!(table.frames(), vec![(6, 1)]);
    }

    #[test]
    fn fr3_a_stopped_guest_keeps_no_display() {
        let mut table = TaskTable::new();
        table.apply(&TaskEvent::Updated(task(5, "a")));
        table.apply(&TaskEvent::Frames {
            task_id: 5,
            display_id: 1,
        });
        table.clear_reported();
        table.clear();
        table.apply(&TaskEvent::Updated(task(5, "a")));
        assert_eq!(table.restore_frames(5), None);
    }

    #[test]
    fn nfr5_a_guest_cannot_grow_the_table_without_end() {
        let mut table = TaskTable::new();
        for task_id in 0..MAX_TASKS as i32 {
            assert!(table.apply(&TaskEvent::Updated(task(task_id, "t"))));
        }
        assert!(!table.apply(&TaskEvent::Updated(task(-1, "one too many"))));
        assert!(!table.apply(&TaskEvent::Frames {
            task_id: -1,
            display_id: 1
        }));
        // A task it already knows still changes.
        assert!(table.apply(&TaskEvent::Updated(task(0, "renamed"))));
        assert_eq!(table.len(), MAX_TASKS);
    }

    fn app(package: &str, label: &str) -> AppInfo {
        AppInfo {
            package_name: package.into(),
            label: label.into(),
            icon_png: vec![0x89, b'P', b'N', b'G'],
            ..Default::default()
        }
    }

    #[test]
    fn fr3_an_apps_name_and_icon_come_before_its_tasks_and_go_with_the_last_one() {
        let mut table = TaskTable::new();
        assert!(table.apply(&TaskEvent::App(app("com.example", "Example"))));
        assert!(!table.apply(&TaskEvent::App(app("com.example", "Example"))));
        table.apply(&TaskEvent::Updated(task(1, "a")));
        table.apply(&TaskEvent::Updated(task(2, "b")));
        assert_eq!(
            table.snapshot()[0],
            TaskEvent::App(app("com.example", "Example"))
        );
        table.apply(&TaskEvent::Removed { task_id: 1 });
        assert_eq!(table.apps(), vec![app("com.example", "Example")]);
        table.apply(&TaskEvent::Removed { task_id: 2 });
        assert!(table.apps().is_empty());
    }

    #[test]
    fn nfr5_a_guest_cannot_grow_the_apps_without_end() {
        let mut table = TaskTable::new();
        let mut huge = app("com.huge", "Huge");
        huge.icon_png = vec![0; MAX_ICON_BYTES + 1];
        assert!(table.apply(&TaskEvent::App(huge)));
        assert_eq!(table.apps()[0].label, "Huge");
        assert!(table.apps()[0].icon_png.is_empty());
        for n in 1..MAX_APPS {
            assert!(table.apply(&TaskEvent::App(app(&format!("p{n}"), "p"))));
        }
        assert!(!table.apply(&TaskEvent::App(app("one.too.many", "x"))));
        assert!(table.apply(&TaskEvent::App(app("p1", "renamed"))));
    }

    #[test]
    fn fr7_the_installed_apps_carry_the_names_and_icons_the_guest_gave() {
        let mut table = TaskTable::new();
        assert_eq!(table.installed(), None, "unknown until the guest says");
        table.describe_installed(&app("com.example.clock", "Clock"));
        table.describe_installed(&app("com.example.maps", "Maps"));
        let event = table.installed_event(&["com.example.maps".into(), "com.example.clock".into()]);
        assert!(table.apply(&event));
        assert!(!table.apply(&event), "the same list is no news");
        assert_eq!(
            table.installed(),
            Some(vec![
                app("com.example.clock", "Clock"),
                app("com.example.maps", "Maps")
            ])
        );
        assert_eq!(
            table.snapshot(),
            vec![TaskEvent::Installed(vec![
                app("com.example.clock", "Clock"),
                app("com.example.maps", "Maps")
            ])]
        );

        // Maps is removed; Clock keeps what it was given without being described again.
        let event = table.installed_event(&["com.example.clock".into()]);
        assert!(table.apply(&event));
        assert_eq!(
            table.installed(),
            Some(vec![app("com.example.clock", "Clock")])
        );

        // An app the guest never described goes under its package's name.
        let event = table.installed_event(&["org.example.bare".into()]);
        table.apply(&event);
        let bare = &table.installed().unwrap()[0];
        assert_eq!(bare.label, "org.example.bare");
        assert!(bare.icon_png.is_empty());
    }

    #[test]
    fn fr7_the_installed_apps_stay_while_the_guest_is_stopped() {
        let mut table = TaskTable::new();
        table.describe_installed(&app("com.example.clock", "Clock"));
        let event = table.installed_event(&["com.example.clock".into()]);
        table.apply(&event);
        table.apply(&TaskEvent::Updated(task(1, "a")));
        table.clear();
        assert_eq!(
            table.installed(),
            Some(vec![app("com.example.clock", "Clock")])
        );
        assert_eq!(table.installed_event(&[]), TaskEvent::Installed(Vec::new()));
    }

    #[test]
    fn fr23_a_kept_app_list_stands_until_the_guest_lists_its_apps() {
        let mut table = TaskTable::new();
        let kept = vec![app("com.example.clock", "Clock")];
        assert_eq!(
            table.remember_installed(&[]),
            None,
            "nothing kept is no list"
        );
        assert_eq!(table.installed(), None);
        assert_eq!(
            table.remember_installed(&kept),
            Some(TaskEvent::Installed(kept.clone()))
        );
        assert_eq!(table.installed(), Some(kept.clone()));

        // The guest's own list replaces it, and a kept list no longer changes anything.
        table.describe_installed(&app("com.example.maps", "Maps"));
        let event = table.installed_event(&["com.example.maps".into()]);
        assert!(table.apply(&event));
        assert_eq!(table.remember_installed(&kept), None);
        assert_eq!(
            table.installed(),
            Some(vec![app("com.example.maps", "Maps")])
        );
    }

    #[test]
    fn nfr5_a_guest_cannot_grow_the_installed_apps_without_end() {
        let mut table = TaskTable::new();
        let mut huge = app("com.huge", "Huge");
        huge.icon_png = vec![0; MAX_ICON_BYTES + 1];
        table.describe_installed(&huge);
        let names: Vec<String> = (0..MAX_INSTALLED_APPS + 10)
            .map(|n| format!("p{n:05}"))
            .chain(std::iter::once("com.huge".to_string()))
            .collect();
        let event = table.installed_event(&names);
        table.apply(&event);
        let installed = table.installed().unwrap();
        assert_eq!(installed.len(), MAX_INSTALLED_APPS);
        assert!(installed
            .iter()
            .find(|app| app.package_name == "com.huge")
            .is_none_or(|app| app.icon_png.is_empty()));
        let total: usize = installed.iter().map(|app| app.icon_png.len()).sum();
        assert!(total <= MAX_INSTALLED_ICON_BYTES);
    }

    #[test]
    fn fr6_a_cursor_is_passed_on_when_it_moves_and_only_for_a_known_task() {
        let mut table = TaskTable::new();
        let cursor = |left| TaskEvent::ImeCursor {
            task_id: 7,
            cursor: crate::ime::ImeCursor {
                left,
                top: 10,
                right: left + 2,
                bottom: 40,
            },
        };
        assert!(!table.apply(&cursor(5)), "no such task");
        table.apply(&TaskEvent::Updated(task(7, "Notes")));
        assert!(table.apply(&cursor(5)));
        assert!(!table.apply(&cursor(5)), "it did not move");
        assert!(table.apply(&cursor(6)));
        // A late watcher starts from the tasks alone.
        assert_eq!(table.snapshot(), vec![TaskEvent::Updated(task(7, "Notes"))]);
        table.apply(&TaskEvent::Removed { task_id: 7 });
        table.apply(&TaskEvent::Updated(task(7, "Notes")));
        assert!(table.apply(&cursor(6)), "a new task's cursor is news");
    }

    #[test]
    fn fr44_dsa_key_goes_to_the_apps_focused_task_else_its_newest() {
        let mut other = task(3, "Other");
        other.package_name = "com.example.other".into();
        let tasks = vec![task(5, "Old"), task(9, "New"), other];
        assert_eq!(app_task(&tasks, "com.example").map(|t| t.task_id), Some(9));
        let mut focused = tasks.clone();
        focused[0].focused = true;
        assert_eq!(
            app_task(&focused, "com.example").map(|t| t.task_id),
            Some(5)
        );
        assert!(app_task(&tasks, "com.example.none").is_none());
    }

    #[test]
    fn fr44_window_keys_pass_on_for_a_task_and_are_never_kept() {
        let mut table = TaskTable::new();
        let keys = TaskEvent::WindowKeys(crate::keys::WindowKeys {
            task_id: 7,
            key_codes: vec![crate::keys::keycode::SPACE],
            down: true,
            press_id: 1,
        });
        assert!(!table.apply(&keys), "no such task");
        table.apply(&TaskEvent::Updated(task(7, "Game")));
        assert!(table.apply(&keys));
        assert!(table.apply(&keys), "each press is passed on");
        assert_eq!(table.snapshot(), vec![TaskEvent::Updated(task(7, "Game"))]);
    }

    #[test]
    fn fr5_pointer_capture_is_kept_for_a_late_watcher_until_it_ends() {
        let mut table = TaskTable::new();
        let capture = |captured| TaskEvent::PointerCapture {
            task_id: 7,
            captured,
        };
        assert!(!table.apply(&capture(true)), "no such task");
        table.apply(&TaskEvent::Updated(task(7, "Game")));
        assert!(table.apply(&capture(true)));
        assert!(!table.apply(&capture(true)), "it holds it already");
        // A window manager that starts again knows the task holds it.
        assert_eq!(
            table.snapshot(),
            vec![TaskEvent::Updated(task(7, "Game")), capture(true)]
        );
        assert!(table.apply(&capture(false)));
        assert_eq!(table.snapshot(), vec![TaskEvent::Updated(task(7, "Game"))]);
        // A task that ends holds none.
        table.apply(&capture(true));
        table.apply(&TaskEvent::Removed { task_id: 7 });
        table.apply(&TaskEvent::Updated(task(7, "Game")));
        assert_eq!(table.snapshot(), vec![TaskEvent::Updated(task(7, "Game"))]);
    }

    #[test]
    fn fr6_an_editor_description_is_passed_on_when_it_changes_and_only_for_a_known_task() {
        let mut table = TaskTable::new();
        let editor = |text: &str| TaskEvent::ImeEditor {
            task_id: 7,
            editor: crate::ime::ImeEditor {
                kind: crate::ime::InputKind::Text,
                text: text.into(),
                text_start: 0,
                selection: (1, 1),
                composition: None,
            },
        };
        assert!(!table.apply(&editor("a")), "no such task");
        table.apply(&TaskEvent::Updated(task(7, "Notes")));
        assert!(table.apply(&editor("a")));
        assert!(!table.apply(&editor("a")), "nothing changed");
        assert!(table.apply(&editor("ab")));
        // A late watcher starts from the tasks alone.
        assert_eq!(table.snapshot(), vec![TaskEvent::Updated(task(7, "Notes"))]);
        table.apply(&TaskEvent::Removed { task_id: 7 });
        table.apply(&TaskEvent::Updated(task(7, "Notes")));
        assert!(table.apply(&editor("ab")), "a new task's editor is news");
    }

    fn chat_shortcut(id: &str, rank: u32, manifest: bool, dynamic: bool) -> AppShortcut {
        AppShortcut {
            id: id.into(),
            short_label: id.to_uppercase(),
            rank,
            manifest,
            dynamic,
            ..AppShortcut::default()
        }
    }

    fn list_chat(table: &mut TaskTable) {
        table.describe_installed(&AppInfo {
            package_name: "com.example.chat".into(),
            label: "Chat".into(),
            ..AppInfo::default()
        });
        let event = table.installed_event(&["com.example.chat".into()]);
        table.apply(&event);
    }

    #[test]
    fn fr7_shortcuts_ride_with_the_installed_app_and_survive_its_next_description() {
        let mut table = TaskTable::new();
        list_chat(&mut table);
        let event = table
            .shortcuts_event("com.example.chat", vec![chat_shortcut("a", 0, false, true)])
            .expect("the list changes");
        assert!(table.apply(&event));
        assert_eq!(table.installed().unwrap()[0].shortcuts.len(), 1);
        // The same shortcuts again change nothing.
        assert_eq!(
            table.shortcuts_event("com.example.chat", vec![chat_shortcut("a", 0, false, true)]),
            None
        );
        // An update describes the app again without its shortcuts; the list keeps them.
        list_chat(&mut table);
        assert_eq!(table.installed().unwrap()[0].shortcuts[0].id, "a");
        // Shortcuts of an app that is not listed wait for it; an uninstall drops them.
        assert_eq!(
            table.shortcuts_event("com.example.new", vec![chat_shortcut("b", 0, true, false)]),
            None
        );
        let gone = table.installed_event(&[]);
        table.apply(&gone);
        list_chat(&mut table);
        assert!(table.installed().unwrap()[0].shortcuts.is_empty());
    }

    #[test]
    fn fr7_a_guest_cannot_flood_the_host_with_shortcuts() {
        let mut table = TaskTable::new();
        list_chat(&mut table);
        let mut many: Vec<AppShortcut> = (0..200)
            .map(|n| chat_shortcut(&format!("s{n}"), n, false, true))
            .collect();
        many[0].icon_png = vec![0; MAX_SHORTCUT_ICON_BYTES + 1];
        many.push(chat_shortcut("s1", 1, false, true));
        many.push(chat_shortcut("", 1, false, true));
        let event = table.shortcuts_event("com.example.chat", many).unwrap();
        table.apply(&event);
        let kept = &table.installed().unwrap()[0].shortcuts;
        assert_eq!(kept.len(), MAX_SHORTCUTS);
        assert!(kept[0].icon_png.is_empty());
    }

    #[test]
    fn fr7_the_jump_list_shows_static_then_dynamic_shortcuts_by_rank_and_no_pinned_ones() {
        let pinned = AppShortcut {
            pinned: true,
            ..chat_shortcut("pinned", 0, false, false)
        };
        let shortcuts = vec![
            chat_shortcut("dynamic-1", 1, false, true),
            pinned,
            chat_shortcut("dynamic-0", 0, false, true),
            chat_shortcut("static", 5, true, false),
            chat_shortcut("bad\u{7}id", 0, true, false),
        ];
        let listed: Vec<&str> = jump_list_shortcuts(&shortcuts)
            .into_iter()
            .map(|shortcut| shortcut.id.as_str())
            .collect();
        assert_eq!(listed, vec!["static", "dynamic-0", "dynamic-1"]);
        let many: Vec<AppShortcut> = (0..30)
            .map(|n| chat_shortcut(&format!("s{n}"), n, false, true))
            .collect();
        assert_eq!(jump_list_shortcuts(&many).len(), MAX_JUMP_LIST_TASKS);
    }

    #[test]
    fn fr7_a_shortcut_shows_its_short_label_else_its_long_label_else_its_id() {
        let mut shortcut = chat_shortcut("id", 0, true, false);
        assert_eq!(shortcut.label(), "ID");
        shortcut.short_label = " ".into();
        shortcut.long_label = "Long".into();
        assert_eq!(shortcut.label(), "Long");
        shortcut.long_label.clear();
        assert_eq!(shortcut.label(), "id");
    }
}
