//! Getting what a start may read of a system disk that comes in pieces, for that start.
//!
//! What the recorded starts read comes before Android runs, on a thread of its own, so who starts Android can say how
//! far it is and can be stopped meanwhile. The rest comes while Android starts, and the start is not over before that
//! is there too ([`Fetch::may_begin`]): Android that was up once starts without a connection from then on. An Android
//! that was up once waits for none of this ([`DirectMappedImages::get_ready`]).
//!
//! Where the computer has no connection, or its server is away, it waits and goes on by itself: the host says
//! when the connection is another, and nobody asks on a clock.

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::Instant;

use dsx_files::folder::Bringing;
use dsx_process::getting::Pace;
pub use dsx_process::getting::{Away, Getting};

use super::worker::DirectMappedImages;
use super::{Failure, Progress};
use crate::session::PrerequisiteChange;

/// How far it is, for the log and the status.
pub fn said(getting: &Getting) -> String {
    let mut said = "Android's system is on its way to this computer".to_owned();
    if let Some(left) = getting.left {
        said += &format!(", {} MiB are still to come", left.div_ceil(1 << 20));
    }
    said += match getting.away {
        None => "",
        Some(Away::Connection) => ". It goes on by itself once this computer has a connection",
        Some(Away::Server) => {
            ". Its server does not answer now; start Android again to try once more"
        }
        Some(Away::Room) => {
            ". The disk has no room for the rest; make some, and start Android again to go on"
        }
    };
    said
}

#[derive(Default)]
struct State {
    /// None once it is over.
    now: Option<Getting>,
    /// What is there is enough for Android to run.
    may_begin: bool,
    /// The most that was left, of which a hundredth is news.
    most: u64,
    pace: Pace,
    /// How often something said that asking again may help.
    turns: u64,
    /// Whether the computer has a connection, as the host said last.
    is_connected: bool,
    is_given_up: bool,
    /// Has the host say when the connection is another, for as long as this is there.
    follows: Option<Box<dyn Send>>,
    /// Has the rest asked for once more, which comes while Android starts.
    retry: Option<Box<dyn Fn() + Send + Sync>>,
}

pub(super) struct Shared {
    state: Mutex<State>,
    moved: Condvar,
    changed: PrerequisiteChange,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn again(&self) {
        let retry = {
            let mut state = self.lock();
            state.turns += 1;
            state.retry.take()
        };
        self.moved.notify_all();
        if let Some(retry) = retry {
            retry();
            let mut state = self.lock();
            if state.now.is_some() {
                state.retry.get_or_insert(retry);
            }
        }
    }

    fn say(&self, now: Option<Getting>) {
        let over = {
            let mut state = self.lock();
            state.now = now;
            match now {
                None => (state.follows.take(), state.retry.take()),
                Some(_) => (None, None),
            }
        };
        // Without the lock: it waits for a call of the host's, which may want it.
        drop(over);
        self.changed.changed();
    }

    /// `left` bytes are still to be downloaded. None are for what is on this computer elsewhere. Said only when it moved by a hundredth, or when some come again.
    pub(super) fn left(&self, left: u64) {
        let news = {
            let state = &mut *self.lock();
            let Some(before) = state.now else {
                return;
            };
            if before.away.is_some() {
                state.pace.rests();
            }
            let seconds = state.pace.at(left, Instant::now());
            state.most = state.most.max(left);
            let is_little = |was: u64| was.abs_diff(left) < (state.most / 100).max(1);
            let is_known = before.away.is_none() && is_little(before.left.unwrap_or(0));
            (!is_known).then_some(Getting {
                left: Some(left).filter(|left| *left > 0),
                seconds,
                away: None,
            })
        };
        if news.is_some() {
            self.say(news);
        }
    }

    /// Nothing comes for now.
    fn away(&self, away: Away) {
        let news = {
            let now = self.lock().now;
            now.filter(|now| now.away != Some(away))
        };
        if let Some(now) = news {
            self.say(Some(Getting {
                away: Some(away),
                seconds: None,
                ..now
            }));
        }
    }

    /// The host says how the connection is, while the rest comes.
    fn is_connected(&self, is_so: bool) {
        let now = {
            let mut state = self.lock();
            state.is_connected = is_so;
            state.now
        };
        match now {
            Some(_) if !is_so => self.away(Away::Connection),
            Some(now) if now.away == Some(Away::Connection) => {
                self.say(Some(Getting { away: None, ..now }));
            }
            _ => {}
        }
    }

    /// Some of the rest came, or could not: `left` bytes are still to be downloaded of what `by` brings. `has_room`
    /// says whether the disk has room for that.
    pub(super) fn rest(&self, left: u64, by: &Bringing, has_room: impl FnOnce() -> bool) {
        if by.away() > 0 {
            let is_connected = self.lock().is_connected;
            return self.away(match is_connected {
                true => Away::Server,
                false => Away::Connection,
            });
        }
        // What fails for another reason is not asked for again by itself.
        match by.is_idle() {
            false => self.left(left),
            true if has_room() => self.away(Away::Server),
            true => self.away(Away::Room),
        }
    }

    pub(super) fn is_over(&self) {
        self.say(None);
    }

    /// `retry` has the rest asked for once more.
    pub(super) fn retry_with(&self, retry: Box<dyn Fn() + Send + Sync>) {
        let mut state = self.lock();
        if state.now.is_some() {
            state.retry = Some(retry);
        }
    }
}

/// What gets it, and says how far it is.
pub struct Gets(Arc<Shared>);

impl Gets {
    /// `None` when it is over.
    pub fn say(&self, now: Option<Getting>) {
        self.0.say(now);
    }

    /// How often something said that asking again may help.
    pub fn turns(&self) -> u64 {
        self.0.lock().turns
    }

    pub fn is_given_up(&self) -> bool {
        self.0.lock().is_given_up
    }

    /// Android may run with what is there, though its start is not over before the rest is.
    pub fn may_begin(&self) {
        self.0.lock().may_begin = true;
        self.0.changed.changed();
    }
}

/// What a start waits for. It is given up when this is dropped; what came stays.
pub struct Fetch(Arc<Shared>);

impl Fetch {
    /// With what gets it. `changed` is said each time that [`Fetch::now`] says something else.
    pub fn new(changed: PrerequisiteChange) -> (Fetch, Gets) {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                now: Some(Getting::default()),
                ..State::default()
            }),
            moved: Condvar::new(),
            changed,
        });
        (Fetch(Arc::clone(&shared)), Gets(shared))
    }

    /// How far it is, or `None` when it is over: all is there, or the start says why it is not.
    pub fn now(&self) -> Option<Getting> {
        self.0.lock().now
    }

    /// Whether Android may run now, and the rest comes meanwhile.
    pub fn may_begin(&self) -> bool {
        self.0.lock().may_begin
    }

    /// The user asks for it again.
    pub fn again(&self) {
        self.0.again();
    }
}

impl Drop for Fetch {
    fn drop(&mut self) {
        let over = {
            let mut state = self.0.lock();
            state.is_given_up = true;
            (state.follows.take(), state.retry.take())
        };
        self.0.moved.notify_all();
        drop(over);
    }
}

impl DirectMappedImages {
    /// Gets what a start may read of the image `version` in `dir`, for the Android of `user`. `None` when nothing is
    /// missing, and for an Android that was up already with this image, which is known without a look at the disk.
    /// `changed` is said each time that [`Fetch::now`] says something else.
    pub fn get_ready(
        self: &Arc<Self>,
        version: &str,
        dir: &Path,
        user: &str,
        changed: PrerequisiteChange,
    ) -> Option<Fetch> {
        if self.store.was_up(version) {
            return None;
        }
        let is_first_there = self.is_there_in_pieces(version, dir);
        if is_first_there && self.store.needed_left(version, dir) == 0 {
            return None;
        }
        let (fetch, its) = Fetch::new(changed);
        let images = Arc::clone(self);
        let (version, dir, user) = (version.to_owned(), dir.to_owned(), user.to_owned());
        let begun = thread::Builder::new()
            .name("dsa-system-disk".into())
            .spawn(move || {
                images.count_boot(true);
                let came = is_first_there || images.get(&its.0, &version, &dir, &user);
                let left = match came {
                    true => images.store.needed_left(&version, &dir),
                    false => 0,
                };
                if left > 0 {
                    its.0.left(images.to_get(&version, &dir).1);
                    images.follow_rest(&its.0, &version, &user);
                    its.may_begin();
                }
                images.count_boot(false);
                if left == 0 {
                    its.say(None);
                }
            });
        // Without a thread the start gets it itself.
        begun.ok().map(|_| fetch)
    }

    /// Has the rest told of, which comes once Android runs from the disk.
    fn follow_rest(&self, shared: &Arc<Shared>, version: &str, user: &str) {
        self.fetches()
            .insert(version.to_owned(), Arc::downgrade(shared));
        let its = Arc::downgrade(shared);
        let told = (self.reconnects)(user)(Box::new(move |is_so| {
            if let Some(its) = its.upgrade() {
                its.is_connected(is_so);
            }
        }));
        match told {
            Ok(follows) => {
                let before = shared.lock().follows.replace(follows);
                drop(before);
            }
            Err(why) => self.say(&format!(
                "direct-mapped: nobody says when the connection is back: {why}"
            )),
        }
    }

    /// Who waits for the rest of the image `version`.
    pub(super) fn fetch_of(&self, version: &str) -> Option<Weak<Shared>> {
        self.fetches().remove(version)
    }

    /// Whether what a start reads is there now.
    fn get(&self, shared: &Arc<Shared>, version: &str, dir: &Path, user: &str) -> bool {
        let mut follows = None;
        loop {
            let turns = shared.lock().turns;
            let gives_up = || self.stopping() || shared.lock().is_given_up;
            // With what comes after it. How far it is is told in bytes of the disk, of which each stands for as much of
            // the download.
            let (first, whole) = self.to_get(version, dir);
            shared.left(whole);
            let mut progress = |progress: &Progress| {
                let left = progress.total.saturating_sub(progress.done) as f64;
                let left = first as f64 * left / progress.total.max(1) as f64;
                shared.left(whole.saturating_sub(first) + left as u64);
            };
            let why = match self.come_for(version, dir, &mut progress, &gives_up) {
                Ok(()) => return true,
                Err(Failure::Away(why)) => why,
                // Whatever else keeps it away, the start finds that too and says it.
                Err(_) => return false,
            };
            let is_connected = shared.lock().is_connected;
            shared.away(match is_connected {
                true => Away::Server,
                false => Away::Connection,
            });
            if follows.is_none() {
                self.say(&format!(
                    "direct-mapped: the system disk of {version} waits for a connection: {why}"
                ));
                // The host says at once how it is now, so a connection that was cut for a moment only is asked over
                // again at once.
                let its = Arc::clone(shared);
                let told = (self.reconnects)(user)(Box::new(move |is_so| {
                    its.lock().is_connected = is_so;
                    if is_so {
                        its.again();
                    }
                }));
                match told {
                    Ok(its) => follows = Some(its),
                    Err(why) => {
                        self.say(&format!(
                            "direct-mapped: nobody says when the connection is back: {why}"
                        ));
                        return false;
                    }
                }
            }
            let state = shared.lock();
            let waits = |state: &mut State| state.turns == turns && !state.is_given_up;
            let state = shared.moved.wait_while(state, waits);
            if state.unwrap_or_else(PoisonError::into_inner).is_given_up {
                return false;
            }
        }
    }
}
