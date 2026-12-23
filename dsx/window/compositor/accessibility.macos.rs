//! Each task window's accessibility tree on macOS: the guest task's nodes, as VoiceOver and
//! every other accessibility client (an agent that drives the desktop among them) read them.
//!
//! The window's view gives its clients the task's top nodes ([`view_children`]), what is under a
//! point ([`view_hit`]) and what has the focus ([`view_focus`]). Each node is an
//! `NSAccessibilityElement` that answers from the tree as it is when it is asked, so nothing is
//! written into it when the tree changes. A client's action becomes the node's own accessibility
//! action in the guest: pressing a list's row moves no pointer. What each node says is in
//! [`crate::ax`], and when the tree is read in [`crate::tree_watch`], both shared with the other
//! hosts: continuously while VoiceOver or Switch Control is on, and once for each read of any
//! other client. Until a client asks, nothing runs and the guest reads nothing.
//!
//! A node's element stays the same object for as long as the node's window and view live in the
//! guest ([`Node::stable_id`]), also when the tree was read anew meanwhile, so what a client
//! holds goes on naming the same node.
//!
//! AppKit calls accessibility on the main thread, where everything here lives; the watch only
//! writes the tree behind its lock and posts to the main thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use block2::RcBlock;
use dsx_base::ui_language::host::user_language;
use dsx_base::ui_text::caption::{loading_name, show_on_screen};
use objc2::msg_send;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::sel;

use crate::accessibility::{ActionRequest, Announcement, Node, Role, Tree};
use crate::ax::{self, AxAction, AxTarget, AxValue};
use crate::compositor::window_tasks::WindowTasks;
use crate::input::view;
use crate::objc::{class, ns_string, on_main, string_of, CGRect, NSRange, NOT_FOUND};
use crate::program_names::names;
use crate::tree_watch::{TreeHost, TreeReader, TreeSignals, TreeState};
use crate::ui_automation::{is_control_element_for, AppTrees};

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    fn NSAccessibilityPostNotification(element: *const AnyObject, notification: *const AnyObject);
    fn NSAccessibilityPostNotificationWithUserInfo(
        element: *const AnyObject,
        notification: *const AnyObject,
        info: *const AnyObject,
    );
    fn NSAccessibilityRoleDescription(
        role: *const AnyObject,
        subrole: *const AnyObject,
    ) -> *mut AnyObject;
}

/// The most notifications one batch of changes posts; past it the window says its layout
/// changed instead.
const MAX_NOTICES: usize = 64;

/// What a subsystem hands its windows' trees.
pub struct AxGuest {
    /// The way to the service's trees.
    pub trees: AppTrees,
    /// The guest's role for a node.
    pub role: fn(&Node) -> Role,
    /// The task each window shows.
    pub tasks: WindowTasks,
}

static GUEST: OnceLock<AxGuest> = OnceLock::new();

/// What a window's elements share with its watch thread.
struct Shared {
    task_id: i32,
    state: Mutex<TreeState>,
    signals: TreeSignals,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, TreeState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl TreeHost for Shared {
    fn with_state(&self, run: &mut dyn FnMut(&mut TreeState)) {
        run(&mut self.lock());
    }

    fn signals(&self) -> &TreeSignals {
        &self.signals
    }

    fn post(&self) {
        let task_id = self.task_id;
        on_main(move || came(task_id));
    }
}

/// Which part of a window's tree an element is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
    /// A node, by its ID in the tree now.
    Node(u32),
    /// The scroll bar of a node that scrolls.
    ScrollBar(u32),
}

impl Part {
    fn node(self) -> u32 {
        match self {
            Part::Node(id) | Part::ScrollBar(id) => id,
        }
    }

    fn with_node(self, id: u32) -> Part {
        match self {
            Part::Node(_) => Part::Node(id),
            Part::ScrollBar(_) => Part::ScrollBar(id),
        }
    }
}

struct Element {
    object: Retained<AnyObject>,
    /// What names its node in every tree; empty when the guest does not say.
    stable_id: String,
}

/// One task window's tree.
struct AxWindow {
    /// The window's view, which outlives its entry here.
    view: *const AnyObject,
    shared: Arc<Shared>,
    reader: TreeReader,
    elements: HashMap<Part, Element>,
    /// What the window shows before the app's first tree has come.
    loading: Option<Retained<AnyObject>>,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<i32, AxWindow>> = RefCell::new(HashMap::new());
    /// The window and the part each living element is, by its address. An element a client still
    /// holds after its node has gone is in here no more, and answers nothing.
    static PARTS: RefCell<HashMap<usize, (i32, Part)>> = RefCell::new(HashMap::new());
}

/// Hands the windows their guest, before any window opens, and follows VoiceOver and Switch
/// Control as the user turns them on and off.
pub fn start(guest: AxGuest) {
    if GUEST.set(guest).is_err() {
        return;
    }
    if let Err(why) = watch_assistive() {
        names().log(&format!(
            "VoiceOver turning on or off is not followed: {why}"
        ));
    }
}

/// The window of task `task_id` opened, with `view` as its view. Nothing is read until a client
/// asks.
pub fn opened(task_id: i32, view: &AnyObject) {
    let Some(guest) = GUEST.get() else {
        return;
    };
    let window = AxWindow {
        view,
        shared: Arc::new(Shared {
            task_id,
            state: Mutex::new(TreeState::default()),
            signals: TreeSignals::default(),
        }),
        reader: TreeReader::new(
            task_id,
            guest.tasks.clone(),
            Some(Arc::clone(&guest.trees)),
            names().thread("accessibility"),
            Arc::new(|line: &str| names().log(line)),
        ),
        elements: HashMap::new(),
        loading: None,
    };
    WINDOWS.with(|windows| windows.borrow_mut().insert(task_id, window));
}

/// The window of task `task_id` is closing: its watch ends and its elements answer nothing more.
pub fn closed(task_id: i32) {
    let window = WINDOWS.with(|windows| windows.borrow_mut().remove(&task_id));
    let Some(mut window) = window else {
        return;
    };
    window.reader.close(Some(&window.shared));
    let gone: Vec<Element> = window
        .elements
        .drain()
        .map(|(_, element)| element)
        .collect();
    forget(&gone);
}

fn forget(gone: &[Element]) {
    PARTS.with(|parts| {
        let mut parts = parts.borrow_mut();
        for element in gone {
            parts.remove(&(Retained::as_ptr(&element.object) as usize));
        }
    });
}

/// Whether the user has a program of the system that reads or drives the screen for them on.
fn assistive() -> bool {
    unsafe {
        let Ok(workspaces) = class(c"NSWorkspace") else {
            return false;
        };
        let workspace: *mut AnyObject = msg_send![workspaces, sharedWorkspace];
        if workspace.is_null() {
            return false;
        }
        let voice_over: bool = msg_send![workspace, isVoiceOverEnabled];
        let switch_control: bool = msg_send![workspace, isSwitchControlEnabled];
        voice_over || switch_control
    }
}

/// VoiceOver or Switch Control was turned on or off: each window looks at its watch.
unsafe extern "C-unwind" fn assistive_changed(
    _this: &AnyObject,
    _: Sel,
    _key: *mut AnyObject,
    _of: *mut AnyObject,
    _change: *mut AnyObject,
    _context: *mut c_void,
) {
    on_main(|| {
        let open: Vec<i32> = WINDOWS.with(|windows| {
            windows
                .try_borrow()
                .map_or_else(|_| Vec::new(), |windows| windows.keys().copied().collect())
        });
        for task_id in open {
            came(task_id);
        }
    });
}

/// Hears of VoiceOver and Switch Control through key-value observing, which AppKit offers for
/// both, for as long as the window host runs.
fn watch_assistive() -> Result<(), String> {
    unsafe {
        let mut builder =
            ClassBuilder::new(&names().class("AssistiveObserver"), class(c"NSObject")?)
                .ok_or("the observer's class is already defined")?;
        builder.add_method(
            sel!(observeValueForKeyPath:ofObject:change:context:),
            assistive_changed as unsafe extern "C-unwind" fn(_, _, _, _, _, _),
        );
        let observer: Option<Retained<AnyObject>> = msg_send![builder.register(), new];
        let observer = observer.ok_or("no observer")?;
        let workspace: *mut AnyObject = msg_send![class(c"NSWorkspace")?, sharedWorkspace];
        if workspace.is_null() {
            return Err("no workspace".into());
        }
        for key in ["voiceOverEnabled", "switchControlEnabled"] {
            let _: () = msg_send![
                workspace,
                addObserver: &*observer,
                forKeyPath: &*ns_string(key),
                options: 0usize,
                context: std::ptr::null_mut::<c_void>()
            ];
        }
        // The window host observes until it quits, which ends the process.
        std::mem::forget(observer);
        Ok(())
    }
}

/// Runs `f` on task `task_id`'s window. `None` when it has gone, or while its state is in use
/// (AppKit calling back from inside a call made here). A panic never unwinds into AppKit.
fn with_window<R>(task_id: i32, f: impl FnOnce(&mut AxWindow) -> R) -> Option<R> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        WINDOWS.with(|windows| {
            let mut windows = windows.try_borrow_mut().ok()?;
            windows.get_mut(&task_id).map(f)
        })
    }))
    .ok()
    .flatten()
}

/// The task whose window has the view `view`.
fn task_of(view: &AnyObject) -> Option<i32> {
    WINDOWS.with(|windows| {
        windows
            .try_borrow()
            .ok()?
            .iter()
            .find(|(_, window)| std::ptr::eq(window.view, view))
            .map(|(task_id, _)| *task_id)
    })
}

impl AxWindow {
    /// The element of `part` of the tree, made the first time a client reaches it.
    fn element(&mut self, part: Part, stable_id: &str) -> Option<Retained<AnyObject>> {
        if let Some(element) = self.elements.get(&part) {
            return Some(element.object.clone());
        }
        let class = match part {
            Part::Node(_) => node_class(),
            Part::ScrollBar(_) => scroll_bar_class(),
        };
        let object: Option<Retained<AnyObject>> = unsafe { msg_send![class.ok()?, new] };
        let object = object?;
        let address = Retained::as_ptr(&object) as usize;
        PARTS.with(|parts| {
            parts
                .borrow_mut()
                .insert(address, (self.shared.task_id, part))
        });
        self.elements.insert(
            part,
            Element {
                object: object.clone(),
                stable_id: stable_id.to_string(),
            },
        );
        Some(object)
    }

    /// The elements of the nodes `ids`.
    fn nodes(&mut self, ids: &[u32]) -> Vec<Retained<AnyObject>> {
        let named: Vec<(u32, String)> = {
            let state = self.shared.lock();
            ids.iter()
                .filter_map(|id| Some((*id, state.tree.node(*id)?.stable_id.clone())))
                .collect()
        };
        named
            .iter()
            .filter_map(|(id, stable_id)| self.element(Part::Node(*id), stable_id))
            .collect()
    }

    /// The tree was replaced: every element whose node the new tree has too, by the name that
    /// outlives a tree, is that node's from now on. Returns the elements whose nodes are gone.
    fn rebind(&mut self) -> Vec<Element> {
        let ids: HashMap<String, u32> = {
            let state = self.shared.lock();
            let mut ids = HashMap::new();
            let mut stack = state.tree.roots().to_vec();
            while let Some(node) = stack.pop().and_then(|id| state.tree.node(id)) {
                if !node.stable_id.is_empty() {
                    ids.insert(node.stable_id.clone(), node.id);
                }
                stack.extend(node.children.iter().copied());
            }
            ids
        };
        let mut gone = Vec::new();
        for (part, element) in std::mem::take(&mut self.elements) {
            match ids.get(&element.stable_id) {
                Some(id) => {
                    let part = part.with_node(*id);
                    PARTS.with(|parts| {
                        parts.borrow_mut().insert(
                            Retained::as_ptr(&element.object) as usize,
                            (self.shared.task_id, part),
                        )
                    });
                    self.elements.insert(part, element);
                }
                None => gone.push(element),
            }
        }
        gone
    }

    /// Takes the elements of the nodes `ids`, which left the tree.
    fn removed(&mut self, ids: &[u32]) -> Vec<Element> {
        ids.iter()
            .flat_map(|id| [Part::Node(*id), Part::ScrollBar(*id)])
            .filter_map(|part| self.elements.remove(&part))
            .collect()
    }
}

/// What came for task `task_id`'s window: its notifications are posted, and the window looks
/// whether its watch should start or end.
fn came(task_id: i32) {
    let assistive = assistive();
    let view = with_window(task_id, |window| window.view);
    // SAFETY: the view lives as long as its window's entry, on this thread.
    let Some(view) = view.and_then(|view| unsafe { view.as_ref() }) else {
        return;
    };
    let ns_window: *mut AnyObject = unsafe { msg_send![view, window] };
    let focused: bool = !ns_window.is_null() && unsafe { msg_send![ns_window, isKeyWindow] };
    let mut posts: Vec<(Retained<AnyObject>, &'static str)> = Vec::new();
    let mut of_window: Vec<&'static str> = Vec::new();
    let mut said: Vec<Announcement> = Vec::new();
    let mut all_gone = Vec::new();
    with_window(task_id, |window| {
        let (pending, announcements) = {
            let mut state = window.shared.lock();
            (
                std::mem::take(&mut state.pending),
                std::mem::take(&mut state.announcements),
            )
        };
        said = announcements;
        for batch in &pending {
            all_gone.extend(if batch.0.replaced {
                window.rebind()
            } else {
                window.removed(&batch.0.removed)
            });
            let notices = {
                let state = window.shared.lock();
                said.extend(ax::live_texts(&state.tree, &batch.0));
                ax::notices(&state.tree, batch, focused, MAX_NOTICES)
            };
            for (target, notice) in notices {
                match target {
                    AxTarget::Window => of_window.push(notice),
                    // A node no client has read has no element, and nobody waits for it; the
                    // one that takes the focus is where a client goes next.
                    AxTarget::Node(id) if notice == ax::FOCUS => {
                        posts.extend(window.nodes(&[id]).into_iter().map(|node| (node, notice)));
                    }
                    AxTarget::Node(id) => {
                        if let Some(element) = window.elements.get(&Part::Node(id)) {
                            posts.push((element.object.clone(), notice));
                        }
                    }
                }
            }
        }
        if window.shared.lock().tree.epoch().is_some() {
            window.loading = None;
        }
        let shared = Arc::clone(&window.shared);
        window.reader.serve(&shared, assistive);
        if window.reader.continuous() && !assistive {
            // The user turned it off, which the system says itself: its watch ends now, with
            // no wait for a client that may come back. What it forgot is announced next.
            window.reader.close(Some(&shared));
            shared.post();
        } else {
            window.reader.tick(Some(&shared), assistive, assistive);
        }
    });
    forget(&all_gone);
    // Posted with no state in use: a client may ask back at once.
    for element in &all_gone {
        post(&element.object, "AXUIElementDestroyed");
    }
    for notice in of_window {
        post(view, notice);
    }
    for (element, notice) in &posts {
        post(element, notice);
    }
    if !ns_window.is_null() {
        for announcement in &said {
            // SAFETY: the window was the view's a moment ago, on this thread.
            if let Err(why) = unsafe { announce(&*ns_window, announcement) } {
                names().log(&format!("an app's announcement was not said: {why}"));
            }
        }
    }
}

fn post(element: &AnyObject, notice: &str) {
    // SAFETY: AppKit's call on the main thread, with an element that lives through it.
    unsafe { NSAccessibilityPostNotification(element, &*ns_string(notice)) };
}

unsafe fn announce(window: &AnyObject, announcement: &Announcement) -> Result<(), String> {
    let info: Allocated<AnyObject> = msg_send![class(c"NSMutableDictionary")?, alloc];
    let info: Option<Retained<AnyObject>> = msg_send![info, init];
    let info = info.ok_or("out of memory")?;
    let _: () = msg_send![
        &*info,
        setObject: &*ns_string(&announcement.text),
        forKey: &*ns_string("AXAnnouncementKey")
    ];
    let priority: *mut AnyObject = msg_send![
        class(c"NSNumber")?,
        numberWithInteger: ax::priority(announcement)
    ];
    let _: () = msg_send![
        &*info,
        setObject: priority,
        forKey: &*ns_string("AXPriorityKey")
    ];
    NSAccessibilityPostNotificationWithUserInfo(
        window,
        &*ns_string("AXAnnouncementRequested"),
        &*info,
    );
    Ok(())
}

// --- What the window's view answers ---------------------------------------------------------

/// A client read the window of `task_id`: its tree is read when it is due.
fn asked(task_id: i32) {
    let assistive = assistive();
    with_window(task_id, |window| {
        let shared = Arc::clone(&window.shared);
        window.reader.asked(&shared, assistive);
        window.reader.tick(Some(&shared), assistive, assistive);
    });
}

/// The task's top nodes, which are the accessibility children of the window's view, or an item
/// that says the app is loading before the first tree has come. Empty for a view of no window.
pub fn view_children(view: &AnyObject) -> Vec<Retained<AnyObject>> {
    let Some(task_id) = task_of(view) else {
        return Vec::new();
    };
    asked(task_id);
    let loading = with_window(task_id, |window| {
        window.shared.lock().tree.epoch().is_none() && window.reader.watching()
    });
    if loading == Some(true) {
        return loading_element(task_id, view).into_iter().collect();
    }
    with_window(task_id, |window| {
        let roots = window.shared.lock().tree.roots().to_vec();
        window.nodes(&roots)
    })
    .unwrap_or_default()
}

/// The item that says the app is loading.
fn loading_element(task_id: i32, view: &AnyObject) -> Option<Retained<AnyObject>> {
    if let Some(made) = with_window(task_id, |window| window.loading.clone()).flatten() {
        return Some(made);
    }
    let made: Retained<AnyObject> = unsafe {
        let made: Option<Retained<AnyObject>> =
            msg_send![class(c"NSAccessibilityElement").ok()?, new];
        let made = made?;
        let bounds: CGRect = msg_send![view, bounds];
        let name = ns_string(loading_name(user_language()));
        let _: () = msg_send![&*made, setAccessibilityRole: &*ns_string("AXStaticText")];
        let _: () = msg_send![&*made, setAccessibilityValue: &*name];
        let _: () = msg_send![&*made, setAccessibilityIdentifier: &*ns_string("Loading")];
        let _: () = msg_send![&*made, setAccessibilityParent: view];
        let _: () = msg_send![&*made, setAccessibilityFrameInParentSpace: bounds];
        made
    };
    with_window(task_id, |window| window.loading = Some(made.clone()));
    Some(made)
}

/// The node under `point` of the screen, in `view`'s window.
pub fn view_hit(view: &AnyObject, point: crate::objc::CGPoint) -> Option<Retained<AnyObject>> {
    let task_id = task_of(view)?;
    asked(task_id);
    let (x, y) = view::task_point(view, point)?;
    with_window(task_id, |window| {
        let hit = window.shared.lock().tree.hit(x, y)?;
        window.nodes(&[hit]).pop()
    })
    .flatten()
}

/// The node with the focus in `view`'s window.
pub fn view_focus(view: &AnyObject) -> Option<Retained<AnyObject>> {
    let task_id = task_of(view)?;
    asked(task_id);
    with_window(task_id, |window| {
        let focus = window.shared.lock().tree.client_focus()?;
        window.nodes(&[focus]).pop()
    })
    .flatten()
}

/// An `NSArray` of `objects`.
pub fn array(objects: &[Retained<AnyObject>]) -> Option<Retained<AnyObject>> {
    unsafe {
        let array: Allocated<AnyObject> = msg_send![class(c"NSMutableArray").ok()?, alloc];
        let array: Option<Retained<AnyObject>> = msg_send![array, init];
        let array = array?;
        for object in objects {
            let _: () = msg_send![&*array, addObject: &**object];
        }
        Some(array)
    }
}

// --- What an element answers ----------------------------------------------------------------

fn part_of(this: &AnyObject) -> Option<(i32, Part)> {
    let address = this as *const AnyObject as usize;
    PARTS.with(|parts| parts.try_borrow().ok()?.get(&address).copied())
}

/// Reads the node `this` is, or is the scroll bar of, from the tree as it is now.
fn read<R>(this: &AnyObject, f: impl FnOnce(&Tree, &Node, Role) -> R) -> Option<R> {
    let (task_id, part) = part_of(this)?;
    let role = GUEST.get()?.role;
    with_window(task_id, |window| {
        let state = window.shared.lock();
        let node = state.tree.node(part.node())?;
        Some(f(&state.tree, node, role(node)))
    })
    .flatten()
}

/// Asks the guest for what `make` makes of the node `this` is, or is the scroll bar of. Whether
/// it was asked for.
fn act(this: &AnyObject, make: impl FnOnce(u32, &Tree, &Node) -> Option<ActionRequest>) -> bool {
    let Some((task_id, part)) = part_of(this) else {
        return false;
    };
    with_window(task_id, |window| {
        let start = {
            let mut state = window.shared.lock();
            let epoch = state.tree.epoch()?;
            let request = make(epoch, &state.tree, state.tree.node(part.node())?)?;
            state.queue(request).ok()?
        };
        window.shared.signals.ring();
        if start {
            window.shared.post();
        }
        Some(())
    })
    .flatten()
    .is_some()
}

fn autoreleased(object: Option<Retained<AnyObject>>) -> *mut AnyObject {
    object.map_or(std::ptr::null_mut(), Retained::autorelease_return)
}

fn text(text: Option<String>) -> *mut AnyObject {
    autoreleased(
        text.filter(|text| !text.is_empty())
            .map(|text| ns_string(&text)),
    )
}

fn number(value: Option<f64>) -> *mut AnyObject {
    let made = value.and_then(|value| -> Option<Retained<AnyObject>> {
        unsafe { msg_send![class(c"NSNumber").ok()?, numberWithDouble: value] }
    });
    autoreleased(made)
}

/// The view of the window `this` is in.
fn view_of(this: &AnyObject) -> Option<*const AnyObject> {
    with_window(part_of(this)?.0, |window| window.view)
}

type Object<'a> = unsafe extern "C-unwind" fn(&'a AnyObject, Sel) -> *mut AnyObject;
type Flag<'a> = unsafe extern "C-unwind" fn(&'a AnyObject, Sel) -> Bool;
type Whole<'a> = unsafe extern "C-unwind" fn(&'a AnyObject, Sel) -> isize;
type Range<'a> = unsafe extern "C-unwind" fn(&'a AnyObject, Sel) -> NSRange;
type SetFlag<'a> = unsafe extern "C-unwind" fn(&'a AnyObject, Sel, Bool);

unsafe extern "C-unwind" fn node_role(this: &AnyObject, _: Sel) -> *mut AnyObject {
    // An element whose node has gone is of no role the client knows.
    text(Some(
        read(this, |_, node, role| ax::role_of(node, role).role)
            .unwrap_or("AXUnknown")
            .to_string(),
    ))
}

unsafe extern "C-unwind" fn node_subrole(this: &AnyObject, _: Sel) -> *mut AnyObject {
    text(
        read(this, |_, node, role| ax::role_of(node, role).subrole)
            .flatten()
            .map(str::to_string),
    )
}

unsafe extern "C-unwind" fn node_role_description(this: &AnyObject, _: Sel) -> *mut AnyObject {
    let Some(role) = read(this, |_, node, role| ax::role_of(node, role)) else {
        return std::ptr::null_mut();
    };
    let subrole = role.subrole.map(ns_string);
    NSAccessibilityRoleDescription(
        &*ns_string(role.role),
        subrole
            .as_deref()
            .map_or(std::ptr::null(), |subrole| subrole),
    )
}

unsafe extern "C-unwind" fn node_label(this: &AnyObject, _: Sel) -> *mut AnyObject {
    text(
        read(this, |tree, node, role| {
            ax::label_of(role, &tree.name(node.id)).map(str::to_string)
        })
        .flatten(),
    )
}

unsafe extern "C-unwind" fn node_value(this: &AnyObject, _: Sel) -> *mut AnyObject {
    let value = read(this, |tree, node, role| {
        ax::value_of(node, role, &tree.name(node.id))
    })
    .flatten();
    match value {
        // An empty field has a value: nothing typed.
        Some(AxValue::Text(value)) => autoreleased(Some(ns_string(&value))),
        Some(AxValue::Number(value)) => number(Some(value)),
        None => std::ptr::null_mut(),
    }
}

unsafe extern "C-unwind" fn node_value_description(this: &AnyObject, _: Sel) -> *mut AnyObject {
    text(read(this, |_, node, _| node.state_description.clone()))
}

unsafe extern "C-unwind" fn node_help(this: &AnyObject, _: Sel) -> *mut AnyObject {
    text(read(this, |_, node, _| node.hint.clone()))
}

unsafe extern "C-unwind" fn node_identifier(this: &AnyObject, _: Sel) -> *mut AnyObject {
    text(read(this, |_, node, _| node.view_id.clone()))
}

unsafe extern "C-unwind" fn node_url(this: &AnyObject, _: Sel) -> *mut AnyObject {
    let url = read(this, |_, node, _| node.url.clone()).filter(|url| !url.is_empty());
    let made = url.and_then(|url| -> Option<Retained<AnyObject>> {
        msg_send![class(c"NSURL").ok()?, URLWithString: &*ns_string(&url)]
    });
    autoreleased(made)
}

unsafe extern "C-unwind" fn node_minimum(this: &AnyObject, _: Sel) -> *mut AnyObject {
    number(
        read(this, |_, node, _| {
            node.range.map(|range| f64::from(range.min))
        })
        .flatten(),
    )
}

unsafe extern "C-unwind" fn node_maximum(this: &AnyObject, _: Sel) -> *mut AnyObject {
    number(
        read(this, |_, node, _| {
            node.range.map(|range| f64::from(range.max))
        })
        .flatten(),
    )
}

unsafe extern "C-unwind" fn node_parent(this: &AnyObject, _: Sel) -> *mut AnyObject {
    let Some((task_id, _)) = part_of(this) else {
        return std::ptr::null_mut();
    };
    match read(this, |tree, node, _| tree.parent(node.id)) {
        Some(Some(parent)) => {
            autoreleased(with_window(task_id, |window| window.nodes(&[parent]).pop()).flatten())
        }
        Some(None) => view_of(this).map_or(std::ptr::null_mut(), <*const AnyObject>::cast_mut),
        None => std::ptr::null_mut(),
    }
}

/// The element of the scroll bar of the node `this` is, when it scrolls the way asked for.
fn bar_of(this: &AnyObject, horizontal: Option<bool>) -> Option<Retained<AnyObject>> {
    let (task_id, part) = part_of(this)?;
    let stable_id = read(this, |tree, node, _| {
        ax::scroll_bar(tree, node)
            .filter(|bar| horizontal.is_none_or(|wanted| wanted == bar.horizontal))
            .map(|_| node.stable_id.clone())
    })
    .flatten()?;
    with_window(task_id, |window| {
        window.element(Part::ScrollBar(part.node()), &stable_id)
    })
    .flatten()
}

unsafe extern "C-unwind" fn node_children(this: &AnyObject, _: Sel) -> *mut AnyObject {
    let Some((task_id, _)) = part_of(this) else {
        return std::ptr::null_mut();
    };
    let ids = read(this, |_, node, _| node.children.clone()).unwrap_or_default();
    let mut children = with_window(task_id, |window| window.nodes(&ids)).unwrap_or_default();
    children.extend(bar_of(this, None));
    // A client that goes on reading a window it read long ago has its tree read anew.
    asked(task_id);
    autoreleased(array(&children))
}

unsafe extern "C-unwind" fn node_horizontal_bar(this: &AnyObject, _: Sel) -> *mut AnyObject {
    autoreleased(bar_of(this, Some(true)))
}

unsafe extern "C-unwind" fn node_vertical_bar(this: &AnyObject, _: Sel) -> *mut AnyObject {
    autoreleased(bar_of(this, Some(false)))
}

unsafe extern "C-unwind" fn element_window(this: &AnyObject, _: Sel) -> *mut AnyObject {
    match view_of(this).and_then(|view| view.as_ref()) {
        Some(view) => msg_send![view, window],
        None => std::ptr::null_mut(),
    }
}

unsafe extern "C-unwind" fn element_frame(this: &AnyObject, _: Sel) -> CGRect {
    let bounds = read(this, |_, node, _| node.bounds);
    match (bounds, view_of(this).and_then(|view| view.as_ref())) {
        (Some(bounds), Some(view)) => view::screen_frame(view, bounds),
        _ => CGRect::default(),
    }
}

unsafe extern "C-unwind" fn node_hit(
    this: &AnyObject,
    _: Sel,
    point: crate::objc::CGPoint,
) -> *mut AnyObject {
    autoreleased(
        view_of(this)
            .and_then(|view| view.as_ref())
            .and_then(|view| view_hit(view, point)),
    )
}

unsafe extern "C-unwind" fn node_focus(this: &AnyObject, _: Sel) -> *mut AnyObject {
    autoreleased(
        view_of(this)
            .and_then(|view| view.as_ref())
            .and_then(view_focus),
    )
}

unsafe extern "C-unwind" fn node_listed(this: &AnyObject, _: Sel) -> Bool {
    // A layout that only groups others is passed over, and its children stand in its place.
    Bool::new(
        read(this, |tree, node, role| {
            is_control_element_for(node, role, &tree.name(node.id))
        })
        .unwrap_or(false),
    )
}

unsafe extern "C-unwind" fn node_enabled(this: &AnyObject, _: Sel) -> Bool {
    Bool::new(read(this, |_, node, _| node.states.enabled).unwrap_or(false))
}

unsafe extern "C-unwind" fn node_focused(this: &AnyObject, _: Sel) -> Bool {
    Bool::new(read(this, |tree, node, _| tree.client_focus() == Some(node.id)).unwrap_or(false))
}

unsafe extern "C-unwind" fn node_selected(this: &AnyObject, _: Sel) -> Bool {
    Bool::new(read(this, |_, node, _| node.states.selected).unwrap_or(false))
}

unsafe extern "C-unwind" fn node_expanded(this: &AnyObject, _: Sel) -> Bool {
    Bool::new(read(this, |_, node, _| ax::expanded(node) == Some(true)).unwrap_or(false))
}

unsafe extern "C-unwind" fn node_modal(this: &AnyObject, _: Sel) -> Bool {
    Bool::new(
        read(this, |_, node, _| {
            node.window.as_ref().is_some_and(|window| window.modal)
        })
        .unwrap_or(false),
    )
}

unsafe extern "C-unwind" fn node_rows(this: &AnyObject, _: Sel) -> isize {
    read(this, |_, node, _| {
        node.collection.map_or(0, |collection| collection.rows)
    })
    .unwrap_or(0)
    .max(0) as isize
}

unsafe extern "C-unwind" fn node_columns(this: &AnyObject, _: Sel) -> isize {
    read(this, |_, node, _| {
        node.collection.map_or(0, |collection| collection.columns)
    })
    .unwrap_or(0)
    .max(0) as isize
}

/// `span` items from `at`, as a range of rows or columns.
fn places(at: i32, span: i32) -> NSRange {
    NSRange {
        location: at.max(0) as usize,
        length: span.max(1) as usize,
    }
}

const NO_RANGE: NSRange = NSRange {
    location: NOT_FOUND,
    length: 0,
};

unsafe extern "C-unwind" fn node_row(this: &AnyObject, _: Sel) -> NSRange {
    read(this, |_, node, _| {
        node.collection_item
            .map(|item| places(item.row, item.row_span))
    })
    .flatten()
    .unwrap_or(NO_RANGE)
}

unsafe extern "C-unwind" fn node_column(this: &AnyObject, _: Sel) -> NSRange {
    read(this, |_, node, _| {
        node.collection_item
            .map(|item| places(item.column, item.column_span))
    })
    .flatten()
    .unwrap_or(NO_RANGE)
}

/// The text of the editable node `this` is, as a client may read it: a password's is hidden.
fn units(this: &AnyObject) -> Vec<u16> {
    read(this, |_, node, _| node.value())
        .flatten()
        .unwrap_or_default()
        .encode_utf16()
        .collect()
}

unsafe extern "C-unwind" fn node_characters(this: &AnyObject, _: Sel) -> isize {
    units(this).len() as isize
}

/// The selection of the editable node `this` is, from its start.
fn selection(this: &AnyObject) -> Option<NSRange> {
    read(this, |_, node, _| node.selection)
        .flatten()
        .map(|(from, to)| NSRange {
            location: from.min(to) as usize,
            length: from.abs_diff(to) as usize,
        })
}

fn substring(units: &[u16], range: NSRange) -> String {
    let start = range.location.min(units.len());
    let end = start.saturating_add(range.length).min(units.len());
    String::from_utf16_lossy(&units[start..end])
}

unsafe extern "C-unwind" fn node_selected_range(this: &AnyObject, _: Sel) -> NSRange {
    selection(this).unwrap_or(NO_RANGE)
}

unsafe extern "C-unwind" fn node_selected_text(this: &AnyObject, _: Sel) -> *mut AnyObject {
    text(selection(this).map(|range| substring(&units(this), range)))
}

unsafe extern "C-unwind" fn node_visible_range(this: &AnyObject, _: Sel) -> NSRange {
    NSRange {
        location: 0,
        length: units(this).len(),
    }
}

unsafe extern "C-unwind" fn node_string(
    this: &AnyObject,
    _: Sel,
    range: NSRange,
) -> *mut AnyObject {
    text(Some(substring(&units(this), range)))
}

unsafe extern "C-unwind" fn node_cursor_line(this: &AnyObject, _: Sel) -> isize {
    selection(this).map_or(0, |range| ax::line_at(&units(this), range.location)) as isize
}

unsafe extern "C-unwind" fn node_line(this: &AnyObject, _: Sel, at: isize) -> isize {
    ax::line_at(&units(this), at.max(0) as usize) as isize
}

unsafe extern "C-unwind" fn node_line_range(this: &AnyObject, _: Sel, line: isize) -> NSRange {
    ax::line_range(&units(this), line.max(0) as usize)
        .map_or(NO_RANGE, |(location, length)| NSRange { location, length })
}

/// The action `selector` asks for, if it is one a node answers only when it can do it.
fn action_of(selector: Sel) -> Option<AxAction> {
    [
        (sel!(accessibilityPerformPress), AxAction::Press),
        (sel!(accessibilityPerformShowMenu), AxAction::ShowMenu),
        (sel!(accessibilityPerformIncrement), AxAction::Increment),
        (sel!(accessibilityPerformDecrement), AxAction::Decrement),
        (sel!(setAccessibilityValue:), AxAction::SetValue),
        (sel!(setAccessibilityFocused:), AxAction::SetFocused),
        (sel!(setAccessibilitySelected:), AxAction::SetSelected),
        (sel!(setAccessibilityExpanded:), AxAction::SetExpanded),
        (
            sel!(setAccessibilitySelectedTextRange:),
            AxAction::SetSelectedText,
        ),
    ]
    .into_iter()
    .find(|(known, _)| *known == selector)
    .map(|(_, action)| action)
}

/// Whether `selector` reads something only some nodes have, and whether `node` has it.
fn has(selector: Sel, tree: &Tree, node: &Node) -> Option<bool> {
    let any = |selectors: &[Sel]| selectors.contains(&selector);
    if any(&[sel!(isAccessibilityExpanded)]) {
        return Some(ax::expanded(node).is_some());
    }
    if any(&[sel!(accessibilityMinValue), sel!(accessibilityMaxValue)]) {
        return Some(node.range.is_some());
    }
    if any(&[sel!(accessibilityRowCount), sel!(accessibilityColumnCount)]) {
        return Some(node.collection.is_some());
    }
    if any(&[
        sel!(accessibilityRowIndexRange),
        sel!(accessibilityColumnIndexRange),
    ]) {
        return Some(node.collection_item.is_some());
    }
    if any(&[
        sel!(accessibilityNumberOfCharacters),
        sel!(accessibilitySelectedText),
        sel!(accessibilitySelectedTextRange),
        sel!(accessibilityVisibleCharacterRange),
        sel!(accessibilityStringForRange:),
        sel!(accessibilityInsertionPointLineNumber),
        sel!(accessibilityLineForIndex:),
        sel!(accessibilityRangeForLine:),
    ]) {
        return Some(node.states.editable);
    }
    if any(&[
        sel!(accessibilityHorizontalScrollBar),
        sel!(accessibilityVerticalScrollBar),
    ]) {
        return Some(ax::scroll_bar(tree, node).is_some());
    }
    None
}

unsafe extern "C-unwind" fn node_allowed(this: &AnyObject, _: Sel, selector: Sel) -> Bool {
    let known = read(this, |tree, node, _| match action_of(selector) {
        Some(action) => Some(ax::node_action(node, action).is_some()),
        None => has(selector, tree, node),
    })
    .flatten();
    match (known, class(c"NSAccessibilityElement")) {
        (Some(known), _) => Bool::new(known),
        (None, Ok(superclass)) => {
            msg_send![super(this, superclass), isAccessibilitySelectorAllowed: selector]
        }
        (None, Err(_)) => Bool::NO,
    }
}

fn perform(this: &AnyObject, action: AxAction) -> Bool {
    Bool::new(act(this, |epoch, _, node| ax::perform(epoch, node, action)))
}

unsafe extern "C-unwind" fn node_press(this: &AnyObject, _: Sel) -> Bool {
    perform(this, AxAction::Press)
}

unsafe extern "C-unwind" fn node_show_menu(this: &AnyObject, _: Sel) -> Bool {
    perform(this, AxAction::ShowMenu)
}

unsafe extern "C-unwind" fn node_increment(this: &AnyObject, _: Sel) -> Bool {
    perform(this, AxAction::Increment)
}

unsafe extern "C-unwind" fn node_decrement(this: &AnyObject, _: Sel) -> Bool {
    perform(this, AxAction::Decrement)
}

/// The value a client hands over: a number, or a text.
unsafe fn value_from(value: *mut AnyObject) -> Option<AxValue> {
    if value.is_null() {
        return None;
    }
    let is = |name: &std::ffi::CStr| -> bool {
        class(name).is_ok_and(|class| msg_send![value, isKindOfClass: class])
    };
    if is(c"NSNumber") {
        return Some(AxValue::Number(msg_send![value, doubleValue]));
    }
    (is(c"NSString") || is(c"NSAttributedString")).then(|| AxValue::Text(string_of(value)))
}

unsafe extern "C-unwind" fn node_set_value(this: &AnyObject, _: Sel, value: *mut AnyObject) {
    if let Some(value) = value_from(value) {
        act(this, |epoch, _, node| {
            ax::set_value(epoch, node, &value).ok().flatten()
        });
    }
}

unsafe extern "C-unwind" fn node_set_focused(this: &AnyObject, _: Sel, on: Bool) {
    if on.as_bool() {
        perform(this, AxAction::SetFocused);
    }
}

unsafe extern "C-unwind" fn node_set_selected(this: &AnyObject, _: Sel, on: Bool) {
    if on.as_bool() {
        perform(this, AxAction::SetSelected);
    }
}

unsafe extern "C-unwind" fn node_set_expanded(this: &AnyObject, _: Sel, on: Bool) {
    act(this, |epoch, _, node| {
        ax::set_expanded(epoch, node, on.as_bool())
    });
}

unsafe extern "C-unwind" fn node_set_selected_range(this: &AnyObject, _: Sel, range: NSRange) {
    if range.location != NOT_FOUND {
        act(this, |epoch, _, node| {
            ax::set_selection(epoch, node, (range.location, range.length))
        });
    }
}

/// What macOS has no action of its own for: bringing the node onto the screen.
unsafe extern "C-unwind" fn node_custom_actions(this: &AnyObject, _: Sel) -> *mut AnyObject {
    let can = read(this, |_, node, _| {
        ax::node_action(node, AxAction::ShowOnScreen).is_some()
    });
    if can != Some(true) {
        return std::ptr::null_mut();
    }
    // The element is told apart by its address alone, which names nothing once its node has
    // gone.
    let address = this as *const AnyObject as usize;
    let handler = RcBlock::new(move || -> Bool {
        let object = with_element(address);
        Bool::new(object.is_some_and(|object| perform(&object, AxAction::ShowOnScreen).as_bool()))
    });
    let made = (|| -> Option<Retained<AnyObject>> {
        let action: Allocated<AnyObject> =
            msg_send![class(c"NSAccessibilityCustomAction").ok()?, alloc];
        let action: Option<Retained<AnyObject>> = msg_send![
            action,
            initWithName: &*ns_string(show_on_screen(user_language())),
            handler: &*handler
        ];
        array(&[action?])
    })();
    autoreleased(made)
}

/// The living element at `address`.
fn with_element(address: usize) -> Option<Retained<AnyObject>> {
    let (task_id, part) = PARTS.with(|parts| parts.try_borrow().ok()?.get(&address).copied())?;
    with_window(task_id, |window| {
        window
            .elements
            .get(&part)
            .map(|element| element.object.clone())
    })
    .flatten()
}

// --- A scroll bar ---------------------------------------------------------------------------

fn bar<R>(this: &AnyObject, f: impl FnOnce(ax::AxScrollBar) -> R) -> Option<R> {
    read(this, |tree, node, _| ax::scroll_bar(tree, node))
        .flatten()
        .map(f)
}

unsafe extern "C-unwind" fn bar_role(_: &AnyObject, _: Sel) -> *mut AnyObject {
    text(Some("AXScrollBar".into()))
}

unsafe extern "C-unwind" fn bar_role_description(_: &AnyObject, _: Sel) -> *mut AnyObject {
    NSAccessibilityRoleDescription(&*ns_string("AXScrollBar"), std::ptr::null())
}

unsafe extern "C-unwind" fn bar_value(this: &AnyObject, _: Sel) -> *mut AnyObject {
    number(bar(this, |bar| bar.position).flatten())
}

unsafe extern "C-unwind" fn bar_minimum(_: &AnyObject, _: Sel) -> *mut AnyObject {
    number(Some(0.0))
}

unsafe extern "C-unwind" fn bar_maximum(_: &AnyObject, _: Sel) -> *mut AnyObject {
    number(Some(1.0))
}

/// `NSAccessibilityOrientationVertical` or `NSAccessibilityOrientationHorizontal`.
unsafe extern "C-unwind" fn bar_orientation(this: &AnyObject, _: Sel) -> isize {
    bar(this, |bar| if bar.horizontal { 2 } else { 1 }).unwrap_or(0)
}

unsafe extern "C-unwind" fn bar_parent(this: &AnyObject, _: Sel) -> *mut AnyObject {
    let scrolled = part_of(this).and_then(|(task_id, part)| {
        with_window(task_id, |window| window.nodes(&[part.node()]).pop()).flatten()
    });
    autoreleased(scrolled)
}

unsafe extern "C-unwind" fn bar_children(_: &AnyObject, _: Sel) -> *mut AnyObject {
    autoreleased(array(&[]))
}

unsafe extern "C-unwind" fn bar_listed(this: &AnyObject, _: Sel) -> Bool {
    Bool::new(bar(this, |_| ()).is_some())
}

unsafe extern "C-unwind" fn bar_forward(this: &AnyObject, _: Sel) -> Bool {
    Bool::new(act(this, |epoch, _, node| {
        ax::scroll_step(epoch, node, true)
    }))
}

unsafe extern "C-unwind" fn bar_back(this: &AnyObject, _: Sel) -> Bool {
    Bool::new(act(this, |epoch, _, node| {
        ax::scroll_step(epoch, node, false)
    }))
}

unsafe extern "C-unwind" fn bar_set_value(this: &AnyObject, _: Sel, value: *mut AnyObject) {
    if let Some(AxValue::Number(position)) = value_from(value) {
        act(this, |epoch, tree, node| {
            ax::scroll_to(epoch, tree, node, position)
        });
    }
}

unsafe extern "C-unwind" fn bar_allowed(this: &AnyObject, _: Sel, selector: Sel) -> Bool {
    let known = read(this, |tree, node, _| {
        if selector == sel!(setAccessibilityValue:) {
            return Some(ax::scroll_bar(tree, node).is_some_and(|bar| bar.settable));
        }
        if selector == sel!(accessibilityPerformIncrement) {
            return Some(ax::scroll_step(0, node, true).is_some());
        }
        if selector == sel!(accessibilityPerformDecrement) {
            return Some(ax::scroll_step(0, node, false).is_some());
        }
        None
    })
    .flatten();
    match (known, class(c"NSAccessibilityElement")) {
        (Some(known), _) => Bool::new(known),
        (None, Ok(superclass)) => {
            msg_send![super(this, superclass), isAccessibilitySelectorAllowed: selector]
        }
        (None, Err(_)) => Bool::NO,
    }
}

// --- The classes ----------------------------------------------------------------------------

/// The accessibility element of a guest node.
fn node_class() -> Result<&'static AnyClass, String> {
    static CLASS: OnceLock<Result<&'static AnyClass, String>> = OnceLock::new();
    CLASS
        .get_or_init(|| unsafe {
            let superclass = class(c"NSAccessibilityElement")?;
            let mut b = ClassBuilder::new(&names().class("TaskNode"), superclass)
                .ok_or("the task node's class is already defined")?;
            for (selector, answer) in [
                (sel!(accessibilityRole), node_role as Object<'_>),
                (sel!(accessibilitySubrole), node_subrole),
                (sel!(accessibilityRoleDescription), node_role_description),
                (sel!(accessibilityLabel), node_label),
                (sel!(accessibilityValue), node_value),
                (sel!(accessibilityValueDescription), node_value_description),
                (sel!(accessibilityHelp), node_help),
                (sel!(accessibilityPlaceholderValue), node_help),
                (sel!(accessibilityIdentifier), node_identifier),
                (sel!(accessibilityURL), node_url),
                (sel!(accessibilityMinValue), node_minimum),
                (sel!(accessibilityMaxValue), node_maximum),
                (sel!(accessibilityParent), node_parent),
                (sel!(accessibilityChildren), node_children),
                (sel!(accessibilityHorizontalScrollBar), node_horizontal_bar),
                (sel!(accessibilityVerticalScrollBar), node_vertical_bar),
                (sel!(accessibilityWindow), element_window),
                (sel!(accessibilityTopLevelUIElement), element_window),
                (sel!(accessibilityFocusedUIElement), node_focus),
                (sel!(accessibilitySelectedText), node_selected_text),
                (sel!(accessibilityCustomActions), node_custom_actions),
            ] {
                b.add_method(selector, answer);
            }
            for (selector, answer) in [
                (sel!(isAccessibilityElement), node_listed as Flag<'_>),
                (sel!(isAccessibilityEnabled), node_enabled),
                (sel!(isAccessibilityFocused), node_focused),
                (sel!(isAccessibilitySelected), node_selected),
                (sel!(isAccessibilityExpanded), node_expanded),
                (sel!(isAccessibilityModal), node_modal),
                (sel!(accessibilityPerformPress), node_press),
                (sel!(accessibilityPerformShowMenu), node_show_menu),
                (sel!(accessibilityPerformIncrement), node_increment),
                (sel!(accessibilityPerformDecrement), node_decrement),
            ] {
                b.add_method(selector, answer);
            }
            for (selector, answer) in [
                (sel!(accessibilityRowCount), node_rows as Whole<'_>),
                (sel!(accessibilityColumnCount), node_columns),
                (sel!(accessibilityNumberOfCharacters), node_characters),
                (
                    sel!(accessibilityInsertionPointLineNumber),
                    node_cursor_line,
                ),
            ] {
                b.add_method(selector, answer);
            }
            for (selector, answer) in [
                (sel!(accessibilityRowIndexRange), node_row as Range<'_>),
                (sel!(accessibilityColumnIndexRange), node_column),
                (sel!(accessibilitySelectedTextRange), node_selected_range),
                (sel!(accessibilityVisibleCharacterRange), node_visible_range),
            ] {
                b.add_method(selector, answer);
            }
            for (selector, set) in [
                (
                    sel!(setAccessibilityFocused:),
                    node_set_focused as SetFlag<'_>,
                ),
                (sel!(setAccessibilitySelected:), node_set_selected),
                (sel!(setAccessibilityExpanded:), node_set_expanded),
            ] {
                b.add_method(selector, set);
            }
            b.add_method(
                sel!(accessibilityFrame),
                element_frame as unsafe extern "C-unwind" fn(_, _) -> _,
            );
            b.add_method(
                sel!(accessibilityHitTest:),
                node_hit as unsafe extern "C-unwind" fn(_, _, _) -> _,
            );
            b.add_method(
                sel!(accessibilityStringForRange:),
                node_string as unsafe extern "C-unwind" fn(_, _, _) -> _,
            );
            b.add_method(
                sel!(accessibilityLineForIndex:),
                node_line as unsafe extern "C-unwind" fn(_, _, _) -> _,
            );
            b.add_method(
                sel!(accessibilityRangeForLine:),
                node_line_range as unsafe extern "C-unwind" fn(_, _, _) -> _,
            );
            b.add_method(
                sel!(setAccessibilityValue:),
                node_set_value as unsafe extern "C-unwind" fn(_, _, _),
            );
            b.add_method(
                sel!(setAccessibilitySelectedTextRange:),
                node_set_selected_range as unsafe extern "C-unwind" fn(_, _, _),
            );
            b.add_method(
                sel!(isAccessibilitySelectorAllowed:),
                node_allowed as unsafe extern "C-unwind" fn(_, _, _) -> _,
            );
            Ok(b.register())
        })
        .clone()
}

/// The accessibility element of the scroll bar of a guest node that scrolls.
fn scroll_bar_class() -> Result<&'static AnyClass, String> {
    static CLASS: OnceLock<Result<&'static AnyClass, String>> = OnceLock::new();
    CLASS
        .get_or_init(|| unsafe {
            let superclass = class(c"NSAccessibilityElement")?;
            let mut b = ClassBuilder::new(&names().class("TaskScrollBar"), superclass)
                .ok_or("the task scroll bar's class is already defined")?;
            for (selector, answer) in [
                (sel!(accessibilityRole), bar_role as Object<'_>),
                (sel!(accessibilityRoleDescription), bar_role_description),
                (sel!(accessibilityValue), bar_value),
                (sel!(accessibilityMinValue), bar_minimum),
                (sel!(accessibilityMaxValue), bar_maximum),
                (sel!(accessibilityParent), bar_parent),
                (sel!(accessibilityChildren), bar_children),
                (sel!(accessibilityWindow), element_window),
                (sel!(accessibilityTopLevelUIElement), element_window),
            ] {
                b.add_method(selector, answer);
            }
            for (selector, answer) in [
                (sel!(isAccessibilityElement), bar_listed as Flag<'_>),
                (sel!(isAccessibilityEnabled), node_enabled),
                (sel!(accessibilityPerformIncrement), bar_forward),
                (sel!(accessibilityPerformDecrement), bar_back),
            ] {
                b.add_method(selector, answer);
            }
            b.add_method(sel!(accessibilityOrientation), bar_orientation as Whole<'_>);
            b.add_method(
                sel!(accessibilityFrame),
                element_frame as unsafe extern "C-unwind" fn(_, _) -> _,
            );
            b.add_method(
                sel!(setAccessibilityValue:),
                bar_set_value as unsafe extern "C-unwind" fn(_, _, _),
            );
            b.add_method(
                sel!(isAccessibilitySelectorAllowed:),
                bar_allowed as unsafe extern "C-unwind" fn(_, _, _) -> _,
            );
            Ok(b.register())
        })
        .clone()
}
