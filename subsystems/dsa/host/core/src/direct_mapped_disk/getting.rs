//! Getting what a start reads of a system disk that comes in pieces, before that start.
//!
//! It is on a thread of its own, so who starts Android can say how far it is and can be stopped meanwhile.
//! Where the computer has no connection, or its server is away, it waits and goes on by itself: the host says
//! when the connection is another, and nobody asks on a clock.

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use super::worker::DirectMappedImages;
use super::{Failure, Progress};
use crate::session::PrerequisiteChange;

/// How far it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Getting {
    /// How many bytes of the disk are still to come. None while that is not known.
    pub left: Option<u64>,
    /// Nobody can be asked for them now.
    pub away: Option<Away>,
}

/// Why nobody can be asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Away {
    /// The computer has no connection. It goes on by itself with the next one.
    Connection,
    /// The computer has one, and the server does not answer. Nobody says when it does again, so the user has it
    /// tried once more.
    Server,
}

impl std::fmt::Display for Getting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Android's system is on its way to this computer")?;
        if let Some(left) = self.left {
            write!(f, ", {} MiB are still to come", left.div_ceil(1 << 20))?;
        }
        match self.away {
            None => Ok(()),
            Some(Away::Connection) => {
                f.write_str(". It goes on by itself once this computer has a connection")
            }
            Some(Away::Server) => f.write_str(
                ". Its server does not answer now; start Android again to try once more",
            ),
        }
    }
}

#[derive(Default)]
struct State {
    /// None once it is over.
    now: Option<Getting>,
    /// How often something said that asking again may help.
    turns: u64,
    /// Whether the computer has a connection, as the host said last.
    is_connected: bool,
    is_given_up: bool,
}

struct Shared {
    state: Mutex<State>,
    moved: Condvar,
    changed: PrerequisiteChange,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn again(&self) {
        self.lock().turns += 1;
        self.moved.notify_all();
    }

    fn say(&self, now: Option<Getting>) {
        self.lock().now = now;
        self.changed.changed();
    }

    /// Says it only when it moved by a hundredth.
    fn progress(&self, progress: &Progress) {
        let left = progress.total.saturating_sub(progress.done);
        let is_news = {
            let state = self.lock();
            let before = state.now.filter(|now| now.away.is_none());
            let before = before.and_then(|now| now.left);
            before.is_none_or(|before| before.abs_diff(left) >= progress.total / 100)
        };
        if is_news {
            self.say(Some(Getting {
                left: Some(left),
                away: None,
            }));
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

    /// The user asks for it again.
    pub fn again(&self) {
        self.0.again();
    }
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.0.lock().is_given_up = true;
        self.0.moved.notify_all();
    }
}

impl DirectMappedImages {
    /// Gets what a start reads of the image `version` in `dir`, for the Android of `user`. `None` when nothing is
    /// missing. `changed` is said each time that [`Fetch::now`] says something else.
    pub fn get_ready(
        self: &Arc<Self>,
        version: &str,
        dir: &Path,
        user: &str,
        changed: PrerequisiteChange,
    ) -> Option<Fetch> {
        if self.is_there_in_pieces(version, dir) {
            return None;
        }
        let (fetch, its) = Fetch::new(changed);
        let images = Arc::clone(self);
        let (version, dir, user) = (version.to_owned(), dir.to_owned(), user.to_owned());
        let begun = thread::Builder::new()
            .name("dsa-system-disk".into())
            .spawn(move || {
                images.count_boot(true);
                images.get(&its.0, &version, &dir, &user);
                images.count_boot(false);
                its.say(None);
            });
        // Without a thread the start gets it itself.
        begun.ok().map(|_| fetch)
    }

    fn get(&self, shared: &Arc<Shared>, version: &str, dir: &Path, user: &str) {
        let mut follows = None;
        loop {
            let turns = shared.lock().turns;
            let gives_up = || self.stopping() || shared.lock().is_given_up;
            let mut progress = |progress: &Progress| shared.progress(progress);
            let Err(Failure::Away(why)) = self.come_for(version, dir, &mut progress, &gives_up)
            else {
                // Whatever else keeps it away, the start finds that too and says it.
                return;
            };
            let (left, is_connected) = {
                let state = shared.lock();
                (state.now.and_then(|now| now.left), state.is_connected)
            };
            let away = Some(match is_connected {
                true => Away::Server,
                false => Away::Connection,
            });
            shared.say(Some(Getting { left, away }));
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
                        return;
                    }
                }
            }
            let state = shared.lock();
            let waits = |state: &mut State| state.turns == turns && !state.is_given_up;
            let state = shared.moved.wait_while(state, waits);
            if state.unwrap_or_else(PoisonError::into_inner).is_given_up {
                return;
            }
        }
    }
}
