//! The user's shared folders held by a program of their own session, on a host that asks the user
//! before a program opens one.
//!
//! [`FolderKeeper`] looks at each folder the settings share, which is what has the host ask, and
//! offers Android's kernel those it may open ([`KernelShares`]). [`serve`] is its side of the local
//! API: it hears which folders are shared and says what became of each
//! ([`dsx_files::held_folders`]).
//!
//! - A look waits as long as the user takes to answer, so each is on a thread of its own, which
//!   ends with it. Neither Android's start nor the other folders wait for it.
//! - The folders are looked at when the settings are saved, and when the platform says the user may
//!   have changed what they allow ([`FolderKeeper::look_again`]). Nothing looks on a timer.
//! - The guest mounts a folder once it hears that it is shared, so a kernel that ran before this
//!   program began has the folders first ([`FolderKeeper::ready`]).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use dsa_transport::{Connector, Stop};

use crate::file_share::{ShareHost, Sharing, FOLDERS};
use crate::follower::{watch_until_ended, Log, Reconnect, ServiceStarts};
use crate::held_folders::{FolderState, FolderStates};
use crate::host_api::{HostApiClient, UNTIL_CLOSED};
use crate::kernel_shares::KernelShares;
use crate::queue::Bell;

/// How long the service may take to answer the handshake and the request.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether the host lets this program into a folder. It returns once the user has answered, where
/// the host asks them. A folder that cannot be opened for another reason is not refused: the files
/// in it say why, as on every other host.
pub type Look = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// The user's shared folders, as far as this program may open them. Clones are the same folders.
#[derive(Clone)]
pub struct FolderKeeper(Arc<Keeper>);

struct Keeper {
    host: Arc<dyn ShareHost>,
    look: Look,
    shares: Arc<KernelShares>,
    now: Mutex<Now>,
    /// Held by whoever brings the kernel's folders to what is known, so what is older never comes
    /// last.
    turn: Mutex<()>,
    changed: Bell,
}

#[derive(Default)]
struct Now {
    wanted: HashSet<String>,
    /// What is known of each shared folder, which only the holder of the turn changes, and what of
    /// that the kernel has been brought to.
    known: HashMap<&'static str, FolderState>,
    told: HashMap<&'static str, FolderState>,
    /// The folders being looked at, and whether each is to be looked at once more after that: the
    /// answer on its way may be from before what the user changed.
    looking: HashMap<&'static str, bool>,
    ready: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl FolderKeeper {
    /// Holds the folders `host` knows, each once `look` says that this program may open it.
    pub fn new(host: Arc<dyn ShareHost>, look: Look) -> FolderKeeper {
        FolderKeeper(Arc::new(Keeper {
            host,
            look,
            shares: KernelShares::new(),
            now: Mutex::default(),
            turn: Mutex::default(),
            changed: Bell::new(),
        }))
    }

    /// What offers the kernel the folders.
    pub fn shares(&self) -> &Arc<KernelShares> {
        &self.0.shares
    }

    /// The kernel that runs has what is offered, or none runs: from now on a folder is said to be
    /// shared.
    pub fn ready(&self) {
        lock(&self.0.now).ready = true;
        self.0.changed.ring();
    }

    /// The settings share `folders` and no others.
    pub fn want(&self, folders: Vec<String>) {
        lock(&self.0.now).wanted = folders.into_iter().collect();
        self.0.bring(|now| {
            let Now { known, wanted, .. } = now;
            known.retain(|name, _| wanted.contains(*name));
            for name in FOLDERS.into_iter().filter(|name| wanted.contains(*name)) {
                known.entry(name).or_insert(FolderState::Waiting);
            }
        });
        self.look_again();
    }

    /// The user may have changed what they allow: every shared folder is looked at again.
    pub fn look_again(&self) {
        let mut looks = Vec::new();
        {
            let mut now = lock(&self.0.now);
            for name in FOLDERS {
                if !now.wanted.contains(name) {
                    continue;
                }
                match now.looking.get_mut(name) {
                    Some(again) => *again = true,
                    None => {
                        now.looking.insert(name, false);
                        looks.push(name);
                    }
                }
            }
        }
        for name in looks {
            let keeper = Arc::clone(&self.0);
            let spawned = thread::Builder::new()
                .name("dsa-folder-look".into())
                .spawn(move || while keeper.look(name) {});
            if let Err(why) = spawned {
                eprintln!("the folder {name} cannot be looked at: {why}");
                lock(&self.0.now).looking.remove(name);
            }
        }
    }

    /// What became of each shared folder, in the order the settings list them. One the user does
    /// not have is left out.
    pub fn states(&self) -> FolderStates {
        let now = lock(&self.0.now);
        let state = |name: &'static str| {
            let state = match now.told.get(name)? {
                FolderState::Shared if !now.ready => FolderState::Waiting,
                state => *state,
            };
            Some((name.to_owned(), state))
        };
        FOLDERS.into_iter().filter_map(state).collect()
    }
}

impl Keeper {
    /// Looks at the folder `name` once. True when it is to be looked at again.
    fn look(&self, name: &'static str) -> bool {
        let state = self.host.folder(name).map(|path| match (self.look)(&path) {
            true => FolderState::Shared,
            false => FolderState::Refused,
        });
        self.bring(|now| {
            match state.filter(|_| now.wanted.contains(name)) {
                Some(state) => now.known.insert(name, state),
                None => now.known.remove(name),
            };
        });
        let mut now = lock(&self.now);
        let again = now.looking.insert(name, false) == Some(true) && now.wanted.contains(name);
        if !again {
            now.looking.remove(name);
        }
        again
    }

    /// Makes `change`, and gives the kernel the folders this program may open from then on. The
    /// change is told once the kernel has them.
    fn bring(&self, change: impl FnOnce(&mut Now)) {
        let _turn = lock(&self.turn);
        let folders = {
            let mut now = lock(&self.now);
            change(&mut now);
            let shared = |name: &&str| now.known.get(name) == Some(&FolderState::Shared);
            let shared = FOLDERS.into_iter().filter(shared);
            shared.map(str::to_owned).collect()
        };
        self.shares.follow(&Sharing { on: true, folders });
        {
            let mut now = lock(&self.now);
            now.told = now.known.clone();
        }
        self.changed.ring();
    }
}

/// Holds the user's shared folders for their Android through the local API until `stop`. The
/// service is reached again as [`Reconnect`] says, and without it no folder is shared.
pub fn serve(
    connector: &mut dyn Connector,
    starts: &mut dyn ServiceStarts,
    build: &str,
    keeper: &FolderKeeper,
    stop: &Stop,
    log: Log,
) {
    let mut warned = false;
    let mut reach = Reconnect::new(starts);
    while reach.next(stop) {
        let stream = HostApiClient::connect(connector, build, CONNECT_TIMEOUT)
            .and_then(|client| client.serve_shared_folders())
            .and_then(|stream| {
                let (closer, sender) = (stream.closer()?, stream.sender()?);
                Ok((stream, closer, sender))
            });
        let (mut stream, closer, mut sender) = match stream {
            Ok(stream) => stream,
            Err(why) => {
                if !warned {
                    log(&format!(
                        "Android's shared folders cannot be held yet: {why}"
                    ));
                    warned = true;
                }
                continue;
            }
        };
        warned = false;
        let mut told = None;
        let ending = closer.clone();
        let next = move || stream.next(UNTIL_CLOSED).map_err(|why| why.to_string());
        let ended = watch_until_ended(stop, &keeper.0.changed, closer, next, |wanted| {
            if let Some(folders) = wanted {
                keeper.want(folders);
                // Each save is answered, also one that changes nothing.
                told = None;
                return;
            }
            let states = keeper.states();
            if told.as_ref() != Some(&states) {
                if sender.send_folder_states(&states).is_err() {
                    ending.close();
                }
                told = Some(states);
            }
        });
        if let Some(why) = ended {
            log(&format!(
                "Android's shared folders: the service's connection ended: {why}"
            ));
        }
        // Whether they are still shared is not known until the service says so again.
        keeper.want(Vec::new());
        reach.ended();
    }
}
