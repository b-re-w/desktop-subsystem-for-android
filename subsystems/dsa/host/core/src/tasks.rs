//! The guest's app tasks as the host knows them.
//!
//! The agent in the guest reports each app task the host shows as a window (`GuestWindowUpdated`,
//! `GuestWindowRemoved`) and the name and icon of each app it has a task of (`AppInfo`), and the
//! hwcomposer reports where each task's frames arrive on the graphics stream
//! (`GuestWindowFrames`). The session keeps the latest of these in a [`TaskTable`]
//! and hands every change on as a [`TaskEvent`], so a compositor that connects late starts
//! from the tasks that exist now rather than from nothing.
//!
//! A task as its window knows it (its bounds, what its window shows, the requests the window
//! code makes of it, and how they are folded), the table the session keeps, launcher shortcuts
//! and pin requests are the shared core's (`dsx_window::tasks`) and are re-exported here under
//! their old paths, and so is the shape of a change to the tasks ([`TaskEvent`]), whose app
//! events carry Android's own types. What is the guest's own stays here: its apps and their
//! native code, and how the table reads them ([`TableApp`]).

use crate::native_abi::NativeLibraries;

pub use dsx_window::tasks::{
    app_name, app_task, coalesce, is_valid_shortcut_id, jump_list_shortcuts, AppSettingsPage,
    AppShortcut, Bounds, DensityCaption, FullScreenRequest, GuestWindowOrientation, OverlayWindow,
    PinShortcutRequest, TableApp, Task, TaskRequest, TaskRequestError, TopBarAppearance, MAX_APPS,
    MAX_ICON_BYTES, MAX_INSTALLED_APPS, MAX_INSTALLED_ICON_BYTES, MAX_JUMP_LIST_TASKS,
    MAX_SHORTCUTS, MAX_SHORTCUT_ICON_BYTES, MAX_TASKS, OVERLAY_ID_BASE,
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

/// What a task's window shows of the app: the shared core's view of an [`AppInfo`].
impl dsx_window::tasks::AppLook for AppInfo {
    fn package_name(&self) -> &str {
        &self.package_name
    }

    fn display_name(&self) -> &str {
        AppInfo::display_name(self)
    }

    fn icon_png(&self) -> &[u8] {
        &self.icon_png
    }

    fn caption_icon_png(&self) -> &[u8] {
        &self.caption_icon_png
    }

    fn multiple_windows(&self) -> bool {
        self.multiple_windows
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

/// A change to the guest's tasks: the shared core's event, whose app events carry Android's
/// apps ([`AppInfo`]) and shortcut requests ([`PinShortcutRequest`]).
pub type TaskEvent = dsx_window::tasks::TaskEvent<AppInfo, PinShortcutRequest>;

/// The guest's tasks as they are now, and every change to them from then on, with Android's apps.
pub type TaskWatch = dsx_window::tasks::TaskWatch<AppInfo>;

/// The latest state of each of Android's tasks, and of its apps.
pub type TaskTable = dsx_window::tasks::TaskTable<AppInfo>;

/// What the table of the guest's tasks keeps of an Android app.
impl TableApp for AppInfo {
    fn named(package: &str) -> AppInfo {
        AppInfo {
            package_name: package.to_string(),
            label: package.to_string(),
            icon_png: Vec::new(),
            ..Default::default()
        }
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn set_label(&mut self, label: String) {
        self.label = label;
    }

    fn clear_icon(&mut self) {
        self.icon_png.clear();
    }

    fn shortcuts(&self) -> &[AppShortcut] {
        &self.shortcuts
    }

    fn set_shortcuts(&mut self, shortcuts: Vec<AppShortcut>) {
        self.shortcuts = shortcuts;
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
