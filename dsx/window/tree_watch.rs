//! How a task window has its guest's accessibility tree while a host client reads it: the watch
//! thread, when it starts and ends, and what waits between it and the window's own thread.
//!
//! The provider of each host (UI Automation, macOS' accessibility) keeps a [`TreeState`] behind
//! its own lock ([`TreeHost`]) and one [`TreeReader`] on the window's thread. A client that reads
//! the window ([`TreeReader::asked`]) or acts on a node ([`TreeReader::acted`]) starts a watch
//! as [`ClientDemand`] says; [`watch`] then runs on a thread of its own, takes what the guest
//! sends into the state, sends the actions clients queued and posts to the window, which raises
//! its host's events for the changes that wait ([`TreeState::pending`]). Until a client asks,
//! nothing runs and the guest reads nothing.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use dsx_process::follower::Reconnect;
use dsx_protocol::queue::Bell;
use dsx_transport::Stop;

use crate::accessibility::{
    ActionRequest, Announcement, Changes, ClientDemand, Demand, DemandReason, GuestAccessibility,
    PresenceChange, Tree, TreeError,
};
use crate::compositor::window_tasks::WindowTasks;
use crate::ui_automation::{AppTrees, TreeTurn, ACTION_LINGER, SNAPSHOT_TIMEOUT};

/// The most actions that wait for a watch at once.
pub const MAX_QUEUED_ACTIONS: usize = 32;

/// Where a watch writes what it reports.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// Changes of a tree waiting for the window to raise their events, with the name each node had
/// before them.
pub type PendingChanges = (Changes, Vec<(u32, String)>);

/// What a window's provider shares with its watch thread.
#[derive(Default)]
pub struct TreeState {
    pub tree: Tree,
    /// Actions waiting for the watch to send them to the guest.
    pub queued: Vec<ActionRequest>,
    /// Whether a watch thread runs, continuous or for one read.
    pub watching: bool,
    /// A client read the tree, or asked for an action, while no watch ran: the window reads
    /// the tree once for it ([`TreeReader::serve`]).
    pub wants_read: bool,
    pub wants_action: bool,
    /// What the app asked a screen reader to say, waiting for the window to raise it.
    pub announcements: Vec<Announcement>,
    /// Changes waiting for the window to raise their events.
    pub pending: Vec<PendingChanges>,
    next_request: u32,
}

/// Why an action could not be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeGone;

impl TreeState {
    /// Queues `request` for the watch, with a number of its own. An error when its node is gone,
    /// or when too many actions wait already: a client that piles actions up on a window nobody
    /// watches is not let to grow it. `true` when no watch runs to send it, so the window has to
    /// start one ([`TreeReader::serve`]).
    pub fn queue(&mut self, mut request: ActionRequest) -> Result<bool, NodeGone> {
        if self.tree.epoch() != Some(request.epoch)
            || self.tree.node(request.node_id).is_none()
            || self.queued.len() >= MAX_QUEUED_ACTIONS
        {
            return Err(NodeGone);
        }
        self.next_request = self.next_request.wrapping_add(1);
        request.request_id = self.next_request;
        self.queued.push(request);
        let start = !self.watching && !self.wants_action;
        if start {
            self.wants_action = true;
        }
        Ok(start)
    }

    /// Forgets the tree, and leaves the change for the window to raise.
    pub fn forget(&mut self) {
        let names = names_of(&self.tree);
        let changes = self.tree.clear();
        self.pending.push((changes, names));
    }
}

/// The name of every node of `tree`.
pub fn names_of(tree: &Tree) -> Vec<(u32, String)> {
    let mut names = Vec::new();
    let mut stack: Vec<u32> = tree.roots().to_vec();
    while let Some(id) = stack.pop() {
        if let Some(node) = tree.node(id) {
            names.push((id, tree.name(id)));
            stack.extend(node.children.iter().copied());
        }
    }
    names
}

/// What the window's thread tells the running watch.
#[derive(Default)]
pub struct TreeSignals {
    /// Whether the watch should tell the guest a screen reader listens.
    fast: AtomicBool,
    /// What the running watch sleeps on: rung when a client queues an action, when `fast`
    /// changes and when a read for one client becomes a watch for good. `None` while no
    /// watch runs.
    bell: Mutex<Option<Bell>>,
}

impl TreeSignals {
    fn set_bell(&self, bell: Option<Bell>) {
        *self.bell.lock().unwrap_or_else(|e| e.into_inner()) = bell;
    }

    /// Wakes the running watch, if one runs, for what changed.
    pub fn ring(&self) {
        if let Some(bell) = self.bell.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            bell.ring();
        }
    }

    /// Has the watch tell the guest whether a screen reader listens, waking it when that changed.
    pub fn set_fast(&self, fast: bool) {
        if self.fast.swap(fast, Ordering::Relaxed) != fast {
            self.ring();
        }
    }
}

/// A window's provider, as its watch thread reaches it.
pub trait TreeHost: Send + Sync + 'static {
    /// Runs `run` on the state, behind the provider's lock.
    fn with_state(&self, run: &mut dyn FnMut(&mut TreeState));
    fn signals(&self) -> &TreeSignals;
    /// Has the window raise the events of what came, and look at its watch, on its own thread.
    fn post(&self);
}

/// Runs `run` on the state of `host` and returns what it returns.
fn on_state<R>(host: &dyn TreeHost, run: impl FnOnce(&mut TreeState) -> R) -> Option<R> {
    let mut run = Some(run);
    let mut result = None;
    host.with_state(&mut |state| {
        if let Some(run) = run.take() {
            result = Some(run(state));
        }
    });
    result
}

/// The watch thread of a window, while it runs.
struct Watch {
    stop: Stop,
    /// Whether the watch is for one read and ends by itself; cleared when an assistive
    /// technology comes while it runs, which keeps it.
    once: Arc<AtomicBool>,
    /// Set right before the thread posts to the window for the last time.
    ended: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// When a window's tree is read, and by which watch: kept by the window on its own thread.
pub struct TreeReader {
    /// The window, by the ID of the task it opened for.
    window: i32,
    /// The task the window shows, whose tree is watched: another than `window` once a task
    /// took the window over after a GPU reset.
    tasks: WindowTasks,
    trees: Option<AppTrees>,
    demand: ClientDemand,
    watch: Option<Watch>,
    /// Whether a client listened when the window last looked, so that its going starts the
    /// grace from then.
    was_listening: bool,
    /// The name of the watch's thread.
    thread: String,
    log: Log,
}

impl TreeReader {
    /// A reader that watches nothing until a client asks, and never does without `trees`.
    pub fn new(
        window: i32,
        tasks: WindowTasks,
        trees: Option<AppTrees>,
        thread: String,
        log: Log,
    ) -> TreeReader {
        TreeReader {
            window,
            tasks,
            trees,
            demand: ClientDemand::default(),
            watch: None,
            was_listening: false,
            thread,
            log,
        }
    }

    /// Whether a watch runs, continuous or for one read.
    pub fn watching(&self) -> bool {
        self.watch.is_some()
    }

    /// Whether a watch ended by itself and waits for the window to let it go.
    pub fn finished(&self) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|watch| watch.ended.load(Ordering::Acquire))
    }

    /// Whether a watch runs for as long as an assistive technology uses the window.
    pub fn continuous(&self) -> bool {
        self.demand.continuous()
    }

    /// A client read the window. `assistive` is whether an assistive technology uses it.
    pub fn asked<H: TreeHost>(&mut self, host: &Arc<H>, assistive: bool) {
        let reading = self.watch.is_some();
        if let Some((demand, why)) = self.demand.asked(Instant::now(), assistive, reading) {
            self.start(host, demand, why);
        }
    }

    /// A client asked for an action, which a watch sends.
    pub fn acted<H: TreeHost>(&mut self, host: &Arc<H>) {
        let reading = self.watch.is_some();
        if let Some((demand, why)) = self.demand.acted(Instant::now(), reading) {
            self.start(host, demand, why);
        }
    }

    /// Reads the tree once for a client that is no assistive technology, which read the window
    /// or asked for an action while no watch ran ([`TreeState::wants_read`],
    /// [`TreeState::wants_action`]). Whether it started a watch.
    pub fn serve<H: TreeHost>(&mut self, host: &Arc<H>, assistive: bool) -> bool {
        let (read, action) = on_state(&**host, |state| {
            (
                std::mem::take(&mut state.wants_read),
                std::mem::take(&mut state.wants_action),
            )
        })
        .unwrap_or_default();
        let before = self.watch.is_some();
        if action {
            self.acted(host);
        } else if read {
            self.asked(host, assistive);
        }
        !before && self.watch.is_some()
    }

    /// Starts the watch `demand` asks for, saying `why` in the log. A watch for one read that
    /// runs already becomes continuous when an assistive technology came.
    fn start<H: TreeHost>(&mut self, host: &Arc<H>, demand: Demand, why: DemandReason) {
        let window = self.window;
        let task_id = self.tasks.task_of(window);
        if let Some(watch) = &self.watch {
            if demand == Demand::Continuous && watch.once.swap(false, Ordering::Relaxed) {
                // The read's time limit is gone: the watch waits with none from now on.
                host.signals().ring();
                (self.log)(&format!(
                    "task {task_id}: {why}; watching its accessibility tree from now on"
                ));
            }
            return;
        }
        let Some(trees) = self.trees.clone() else {
            return;
        };
        on_state(&**host, |state| state.watching = true);
        let stop = Stop::new();
        let once = Arc::new(AtomicBool::new(demand == Demand::Snapshot));
        let ended = Arc::new(AtomicBool::new(false));
        (self.log)(&format!(
            "task {task_id}: {why}; {}",
            match demand {
                Demand::Continuous => "watching its accessibility tree",
                Demand::Snapshot => "reading its accessibility tree once",
            }
        ));
        let spawned = {
            let (tasks, host) = (self.tasks.clone(), Arc::clone(host));
            let (stop, once, ended) = (stop.clone(), Arc::clone(&once), Arc::clone(&ended));
            let log = Arc::clone(&self.log);
            thread::Builder::new()
                .name(self.thread.clone())
                .spawn(move || {
                    watch(window, tasks, trees, &*host, stop, once, &*log);
                    // A watch that ended by itself is let go when the window hears of it, and a
                    // later request starts a new one.
                    ended.store(true, Ordering::Release);
                    host.post();
                })
        };
        match spawned {
            Ok(thread) => {
                self.watch = Some(Watch {
                    stop,
                    once,
                    ended,
                    thread,
                })
            }
            Err(error) => {
                (self.log)(&format!("could not watch the accessibility tree: {error}"));
                on_state(&**host, |state| state.watching = false);
                self.demand.end();
            }
        }
    }

    /// Ends the watch. A continuous watch forgets the tree, since nothing keeps it current
    /// any more; one that read the tree once leaves it for the next read to replace.
    fn stop<H: TreeHost>(&mut self, host: Option<&Arc<H>>, why: Option<DemandReason>) {
        let mut once = false;
        if let Some(watch) = self.watch.take() {
            watch.stop.stop();
            once = watch.once.load(Ordering::Relaxed);
            let _ = watch.thread.join();
            if let Some(why) = why {
                (self.log)(&format!(
                    "task {}: {why}; stopped watching its accessibility tree",
                    self.window
                ));
            }
        }
        if let Some(host) = host {
            host.signals().fast.store(false, Ordering::Relaxed);
            host.signals().set_bell(None);
            on_state(&**host, |state| {
                state.watching = false;
                if !once {
                    state.queued.clear();
                    state.forget();
                }
            });
        }
    }

    /// Looks whether clients have gone and whether the watch should tell the guest a screen
    /// reader listens, and returns when it is due to look again: when a watch kept for clients
    /// that no longer listen has been quiet for the grace. The window asks when something it
    /// waits on happens (a client starts or stops listening, a screen reader is turned on or
    /// off, a watch ends by itself) and at that time, never on a schedule.
    pub fn tick<H: TreeHost>(
        &mut self,
        host: Option<&Arc<H>>,
        listening: bool,
        assistive: bool,
    ) -> Option<Instant> {
        let now = Instant::now();
        if self.was_listening && !listening {
            // The last listener went just now: the grace starts from here.
            let _ = self.demand.poll(now, true, assistive);
        }
        self.was_listening = listening;
        if let Some((PresenceChange::Stop, why)) = self.demand.poll(now, listening, assistive) {
            self.stop(host, Some(why));
            if let Some(host) = host {
                host.post();
            }
        }
        if let Some(host) = host {
            host.signals()
                .set_fast(self.demand.continuous() && assistive && listening);
        }
        // A watch that ended by itself (one read done, or the service went away for good)
        // lets a later request start a new one.
        if self.finished() {
            let once = self
                .watch
                .as_ref()
                .is_some_and(|watch| watch.once.load(Ordering::Relaxed));
            self.stop(host, None);
            if !once {
                self.demand.end();
            }
            // Actions that came as the read ended start the next one.
            if let Some(host) = host {
                let waiting = on_state(&**host, |state| {
                    let waiting = !state.queued.is_empty();
                    state.wants_action |= waiting;
                    waiting
                });
                if waiting == Some(true) && self.serve(host, assistive) {
                    host.post();
                }
            }
        }
        self.demand.due(listening)
    }

    /// The window is closing: ends the watch.
    pub fn close<H: TreeHost>(&mut self, host: Option<&Arc<H>>) {
        self.stop(host, None);
        self.demand.end();
    }
}

/// The watch thread: watches the tree of the task window `window` shows (as `tasks` says)
/// through the service until told to stop, and starts over when the connection ends, a tree
/// cannot be taken, or another task takes the window over after a GPU reset, whose tree is
/// then the one watched and acted on. It sends the actions clients queued, and tells the
/// service whether a screen reader listens ([`TreeSignals::set_fast`]).
///
/// A watch for one read (`once`) ends once the tree has come and any action asked for has
/// had [`ACTION_LINGER`] to change the screen, or after [`SNAPSHOT_TIMEOUT`] without a tree.
///
/// It sleeps on a bell ([`crate::ui_automation::TreeWatch::follow`]) that rings when the guest
/// sends something, a client queues an action, a screen reader comes or goes, the window comes to
/// show another task, or the stop comes. Only a read for one client has a time limit, the one
/// above; nothing else wakes it.
pub fn watch(
    window: i32,
    tasks: WindowTasks,
    trees: AppTrees,
    host: &dyn TreeHost,
    stop: Stop,
    once: Arc<AtomicBool>,
    log: &(dyn Fn(&str) + Send + Sync),
) {
    let started = Instant::now();
    let got_tree = Cell::new(false);
    let last_action: Cell<Option<Instant>> = Cell::new(None);
    // When a read for one client is over; a watch for good has no such time.
    let due = || -> Option<Instant> {
        if !once.load(Ordering::Relaxed) {
            return None;
        }
        Some(if got_tree.get() {
            last_action
                .get()
                .map_or_else(Instant::now, |at| at + ACTION_LINGER)
        } else {
            started + SNAPSHOT_TIMEOUT
        })
    };
    let done = || due().is_some_and(|due| Instant::now() >= due);
    let reset = || {
        on_state(host, TreeState::forget);
        host.post();
    };
    let mut failures = 0u32;
    let mut starts = trees.starts();
    let mut reach = Reconnect::new(&mut *starts);
    while reach.next(&stop) {
        if done() {
            return;
        }
        let task_id = tasks.task_of(window);
        let stream = match trees.watch(task_id) {
            Ok(stream) => stream,
            Err(why) => {
                failures += 1;
                if failures == 1 {
                    log(&format!(
                        "task {task_id}: could not watch the accessibility tree: {why}"
                    ));
                }
                continue;
            }
        };
        failures = 0;
        reach.ended();
        let bell = Bell::new();
        host.signals().set_bell(Some(bell.clone()));
        tasks.ring_on_change(&bell);
        // A new watch starts as not listening.
        let mut told_fast = false;
        let turned = stream.follow(&stop, &bell, &mut &due, &mut |sender, event| {
            let Some(event) = event else {
                let shown = tasks.task_of(window);
                if shown != task_id {
                    // The task that ended has no tree; the one that took the window over has.
                    // Actions asked on the old tree are for nodes the new one does not have.
                    log(&format!(
                        "task {shown} took the window of task {task_id} over; watching its \
                         accessibility tree"
                    ));
                    on_state(host, |state| state.queued.clear());
                    reset();
                    return TreeTurn::Again;
                }
                if done() {
                    return TreeTurn::End;
                }
                let fast = host.signals().fast.load(Ordering::Relaxed);
                if fast != told_fast {
                    if sender.set_listening(fast).is_err() {
                        return TreeTurn::Again;
                    }
                    told_fast = fast;
                }
                let queued =
                    on_state(host, |state| std::mem::take(&mut state.queued)).unwrap_or_default();
                for action in &queued {
                    if sender.perform(action).is_err() {
                        return TreeTurn::Again;
                    }
                    last_action.set(Some(Instant::now()));
                }
                return TreeTurn::Wait;
            };
            match event {
                Ok(GuestAccessibility::Announcement(announcement)) => {
                    on_state(host, |state| state.announcements.push(announcement));
                    host.post();
                    TreeTurn::Wait
                }
                Ok(GuestAccessibility::Tree(update)) => {
                    got_tree.set(true);
                    let applied = on_state(host, |state| {
                        let names = names_of(&state.tree);
                        let changes = state.tree.apply(update)?;
                        let changed = !changes.is_empty();
                        if changed {
                            state.pending.push((changes, names));
                        }
                        Ok(changed)
                    });
                    match applied {
                        Some(Ok(changed)) => {
                            if changed {
                                host.post();
                            }
                            TreeTurn::Wait
                        }
                        // A change that missed its tree: watch again, for a full tree.
                        Some(Err(TreeError::Epoch { .. })) | None => TreeTurn::Again,
                        Some(Err(TreeError::Malformed(why))) => {
                            log(&format!(
                                "task {task_id}: dropped an accessibility tree: {why}"
                            ));
                            reset();
                            TreeTurn::Again
                        }
                    }
                }
                Ok(GuestAccessibility::ActionResult(result)) => {
                    if let Err(why) = result.outcome {
                        log(&format!(
                            "task {task_id}: an accessibility action was not done: {why}"
                        ));
                    }
                    TreeTurn::Wait
                }
                Err(why) => {
                    log(&format!(
                        "task {task_id}: the accessibility watch ended: {why}"
                    ));
                    reset();
                    TreeTurn::Again
                }
            }
        });
        match turned {
            Ok(TreeTurn::Again) | Ok(TreeTurn::Wait) => {}
            Ok(TreeTurn::End) => return,
            Err(why) => {
                log(&format!(
                    "task {task_id}: could not follow the accessibility tree: {why}"
                ));
                return;
            }
        }
    }
}
