//! The service's maker of direct-mapped system disks: one background thread for the whole
//! service, which every user's boot asks for the current image's copy.
//!
//! When the service starts, and again each time the image store changed
//! ([`DirectMappedImages::follow`]) or a boot found no copy, the thread looks at the current image.
//! It sleeps until then. A copy made by an earlier run is checked byte by byte against the image's
//! hash first, since the file could have changed while the service was not running; one that is
//! missing, unfinished or wrong is made (resuming an unfinished one) and checked. While a new image
//! is on trial, the copy of the image before it stays too, and is checked first: Android starts
//! from that image until the new one's copy is there, and goes back to it if the new one fails.
//! Copies of other images are removed. The thread runs at the lowest priority the host offers, so
//! the user's Android and the desktop go first.
//!
//! A downloaded image has its copy before it becomes the current one
//! ([`DirectMappedImages::follow`]), so the start that applies it does not wait for the copy. A
//! start that needs a copy which is not done yet (the first image, right after the installation)
//! does not wait behind the thread either: the thread stops, and the start goes on with the copy
//! where it was, several stretches of it beside each other.
//!
//! Where Android runs from the copy alone ([`DirectMappedImages::keep_only_copies`]), the copy is
//! the image's one system disk: the compressed disk goes once the copy is made and checked, and the
//! copy stays for as long as the image does. One that is no longer what the image's signed
//! description says cannot be made again then, so no boot uses it: the image goes, with the reason,
//! and is downloaded again.
//!
//! A boot uses a copy only once this run of the service has checked it
//! ([`DirectMappedImages::boot_disk`]). With no image before the current one to start from, a copy
//! that is not made yet is made as part of that start ([`DirectMappedImages::boot_disk_made`]). A
//! copy that could not be made is tried again by the next start alone: what kept it from being made
//! (a full disk) may be gone by then. The image store asks here which images have their copy
//! ([`StartCopies`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use dsx_api::web::Remote;
use dsx_files::feature_store::{self, Home, Looks};
use dsx_files::folder::{Bringing, Reconnects};
use dsx_files::pieces::PIECE;
use dsx_process::maintenance::Maintenance;

use super::apps::Apps;
use super::coming::{is_in_pieces, Coming, Remotes};
use super::getting;
use super::upkeep::Upkeep;
use super::{Failure, MissingRoom, Progress, Ready, Store, SystemDisk};
use crate::direct_mapped::ImageSupport;
use crate::queue::{Bell, Bells};
use crate::update::store::{Absent, ImageStore, StartCopies};

/// The images the thread keeps the copies of, each by its version and folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// The current image, whose copy is made.
    pub current: (String, PathBuf),
    /// The image before it, while Android starts from that one or may go back to it: its copy
    /// stays as long as it is good.
    pub before: Option<(String, PathBuf)>,
}

/// What the thread asks for the images to keep the copies of.
pub type CurrentImage = Box<dyn Fn() -> Option<Wanted> + Send + Sync>;
/// Where the thread writes what it did.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// What says when the computer of the user it is given has a connection again.
pub(super) type ReconnectsOf = Box<dyn Fn(&str) -> Reconnects + Send + Sync>;

/// The pieces that some start may need and that are not there, by the image's version.
type Left = HashMap<String, BTreeSet<u64>>;

/// What looks after the apps of an image that Android runs from.
pub(super) struct Looked {
    apps: Arc<Apps>,
    pub(super) looks: Looks,
    by: Weak<Bringing>,
}

/// Tells who follows the image store.
fn ring(told: &Mutex<Option<Arc<Bells>>>) {
    let told = told.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(bells) = told {
        bells.ring();
    }
}

/// How often progress is written to the log.
const LOG_EVERY: Duration = Duration::from_secs(15);

#[derive(Default)]
struct State {
    stop: bool,
    /// Versions whose copy this run checked.
    checked: HashSet<String>,
    /// The version whose copy is being checked now.
    checking: Option<String>,
    /// Versions whose copy could not be made, and why. The thread leaves them alone until the
    /// service restarts, or until a start or the user asks for one again.
    failed: HashMap<String, Failed>,
    /// An image that is not the current one yet, and its folder, whose copy is asked for.
    ahead: Option<(String, PathBuf)>,
    /// The version whose copy was made ahead; the copies of others go once it is the current one.
    made_ahead: Option<String>,
    /// How many boots make a copy, or wait to: the thread leaves the store to them.
    boots: usize,
}

/// Why the copy of an image could not be made.
struct Failed {
    why: String,
    /// What the image's disk makes does not have the hash the image names: no start makes
    /// another of it.
    for_good: bool,
    /// The room the disk lacks for it, when that is why.
    room: Option<MissingRoom>,
}

/// How checking a copy an earlier run made went.
enum Check {
    /// It is good, or a boot made and checked it meanwhile.
    Good,
    /// It was not, and is gone, or there is none.
    Gone,
    /// It could not be read.
    Unread,
    Stopped,
}

/// The maker of direct-mapped system disks; see the module.
pub struct DirectMappedImages {
    pub(super) store: Store,
    state: Mutex<State>,
    changed: Condvar,
    /// Wakes the thread to look at the current image.
    wake: Bell,
    /// The bells of the image store followed, rung when a copy was made or could not be.
    told: Arc<Mutex<Option<Arc<Bells>>>>,
    log: Log,
    /// The images whose copy is their one system disk.
    only: OnceLock<Weak<ImageStore>>,
    /// What is still to come of each image that came here since the service started.
    left: Arc<Mutex<Left>>,
    /// Who waits for the rest of an image that Android starts from, by its version.
    fetches: Mutex<HashMap<String, Weak<getting::Shared>>>,
    /// Who Android runs for, by the image's version.
    users: Mutex<HashMap<String, String>>,
    /// The images whose disk Android has now and whose start is not over, by their versions.
    pub(super) looked: Mutex<HashMap<String, Looked>>,
    /// Reads where an image's pieces are.
    pub(super) remotes: Remotes,
    /// Says when the computer of a user has a connection again.
    pub(super) reconnects: ReconnectsOf,
    /// Has the host's maintenance come on the day on which something goes.
    pub(super) upkeep: Arc<Upkeep>,
}

/// The version of the image in the folder `dir`: its `image.json`'s, else the folder's name.
pub fn image_version(dir: &Path) -> Option<String> {
    std::fs::read(dir.join("image.json"))
        .ok()
        .and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok())
        .and_then(|m| m["version"].as_str().map(str::to_string))
        .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
}

/// The disk the image in `dir` ships for its system: `system.vhdx`, or a raw `system.img`.
pub fn image_system_disk(dir: &Path) -> Option<PathBuf> {
    ["system.vhdx", "system.img"]
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.2} GB", bytes as f64 / 1e9)
}

impl DirectMappedImages {
    /// Starts the thread, which keeps the copies in `store` for the image `current` names.
    /// `lower_priority` runs first on the thread, to take it to the host's lowest priority.
    pub fn start(
        store: Store,
        current: CurrentImage,
        lower_priority: Box<dyn FnOnce() -> Result<(), String> + Send>,
        log: Log,
    ) -> Arc<DirectMappedImages> {
        let remotes: Remotes = Arc::new(|from| {
            let web = crate::update::web(env!("CARGO_PKG_VERSION"));
            Arc::new(Remote::new(web, from.url.as_str(), from.size))
        });
        let reconnects = Box::new(dsx_api::web::reconnects);
        Self::start_asking(store, current, lower_priority, log, remotes, reconnects)
    }

    /// The same, with what the pieces of an image are asked for by.
    pub(super) fn start_asking(
        store: Store,
        current: CurrentImage,
        lower_priority: Box<dyn FnOnce() -> Result<(), String> + Send>,
        log: Log,
        remotes: Remotes,
        reconnects: ReconnectsOf,
    ) -> Arc<DirectMappedImages> {
        let upkeep = Upkeep::new(store.clone(), Arc::clone(&remotes), Arc::clone(&log));
        let images = Arc::new(DirectMappedImages {
            upkeep,
            store,
            state: Mutex::default(),
            changed: Condvar::new(),
            wake: Bell::new(),
            told: Arc::default(),
            log,
            only: OnceLock::new(),
            left: Arc::default(),
            looked: Mutex::default(),
            fetches: Mutex::default(),
            users: Mutex::default(),
            remotes,
            reconnects,
        });
        let worker = Arc::clone(&images);
        let spawned = std::thread::Builder::new()
            .name("dsa-direct-mapped".into())
            .spawn(move || {
                if let Err(why) = lower_priority() {
                    (worker.log)(&format!(
                        "direct-mapped: the disk maker runs at normal priority: {why}"
                    ));
                }
                worker.run(&current);
            });
        if let Err(why) = spawned {
            (images.log)(&format!(
                "direct-mapped: the disk maker could not start ({why}); each start of \
                 Android makes the copy it needs"
            ));
        }
        images
    }

    pub(crate) fn log(&self) -> Log {
        Arc::clone(&self.log)
    }

    /// The store the copies are kept in.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Has the thread look at the current image each time `store` changes, whoever changed it:
    /// a downloaded image, one installed by hand, or the way back to the image before. An image
    /// that `store` downloaded becomes current once its copy is made, or cannot be made. `store`
    /// learns here which images have the copy a start needs, and tells who follows it when that
    /// changes.
    pub fn follow(self: &Arc<Self>, store: &ImageStore) {
        let copies: Weak<dyn StartCopies> = Arc::downgrade(self) as Weak<dyn StartCopies>;
        let bells = store.start_with(copies);
        *self.told.lock().unwrap_or_else(|e| e.into_inner()) = Some(bells);
        store.ring_on_change(&self.wake);
        let images = Arc::downgrade(self);
        store.before_current(Box::new(move |version, dir| {
            if let Some(images) = images.upgrade() {
                images.make_ahead(version, dir);
            }
        }));
        // What changed since the thread's first look.
        self.kick();
    }

    /// Has the host run `run` on the next day on which something of an image goes that nobody uses.
    pub fn keep_up_with(&self, run: Maintenance) {
        self.upkeep.asks_for(run);
        // The thread looks for the day.
        self.wake.ring();
    }

    /// Has go what nobody used for long of the images, now.
    pub fn tidy(&self) -> Result<(), String> {
        self.upkeep.tidy()
    }

    /// [`follow`](Self::follow), for a host whose Android runs from the copies alone: a copy is the
    /// one system disk of its image in `store`, whose compressed one goes once the copy is there.
    pub fn keep_only_copies(self: &Arc<Self>, store: &Arc<ImageStore>) {
        let _ = self.only.set(Arc::downgrade(store));
        self.follow(store);
    }

    /// The store of the image in `dir`, when the image's copy is its one system disk.
    fn only_disk_of(&self, dir: &Path) -> Option<Arc<ImageStore>> {
        self.only
            .get()?
            .upgrade()
            .filter(|store| store.is_own_folder(dir))
    }

    /// Whether the image in `dir` has no system disk any more but its copy.
    fn has_only_disk(&self, dir: &Path) -> bool {
        image_system_disk(dir).is_none() && self.only_disk_of(dir).is_some()
    }

    /// Removes the compressed system disk of the image `version` in `dir`, whose copy is made and
    /// checked, where the copy is to be the only one.
    fn let_go_of_compressed(&self, version: &str, dir: &Path) {
        if self.only_disk_of(dir).is_none() {
            return;
        }
        let Some(support) = ImageSupport::from_image_dir(dir) else {
            return;
        };
        let Some(ready) = self.store.ready(version, &support.system_disk) else {
            return;
        };
        match self.store.keep_only(version, dir, &ready) {
            Ok(0) => {}
            Ok(freed) => (self.log)(&format!(
                "direct-mapped: {} is now the one system disk of {version}; the compressed one \
                 ({}) is removed",
                ready.path.display(),
                gigabytes(freed)
            )),
            Err(why) => (self.log)(&format!(
                "direct-mapped: the compressed system disk of {version} stays for now: {why}"
            )),
        }
    }

    /// Gives up the image `version` in `dir`, whose one system disk is gone or is not what the
    /// image's signed description says. Returns why, for the user.
    fn lose(&self, version: &str, dir: &Path) -> String {
        let why = format!(
            "the system disk of Android {version} on this computer is not the one its signed \
             description names: it was changed or damaged, so it is not started. The service \
             downloads this Android again; apps and their data stay"
        );
        (self.log)(&format!("direct-mapped: {why}"));
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.checked.remove(version);
        drop(state);
        if let Some(store) = self.only_disk_of(dir) {
            store.lose(version, &why);
        }
        why
    }

    /// Checks the one system disk of the image `version` in `dir` again, after a boot was refused:
    /// when that disk is what is wrong, the image is given up, and the answer says so.
    pub fn check_refused(&self, version: &str, dir: &Path) -> Option<String> {
        if !self.has_only_disk(dir) {
            return None;
        }
        let expected = ImageSupport::from_image_dir(dir)?.system_disk;
        let stop = || self.stopping();
        let sound = self
            .store
            .verify(version, &expected, &mut self.progress_log(version), &stop);
        matches!(sound, Ok(false)).then(|| self.lose(version, dir))
    }

    /// Has the thread make the copy of the image `version` in `dir`, which is not the current one
    /// yet, and returns once it did, gave up or was stopped.
    pub(super) fn make_ahead(&self, version: &str, dir: &Path) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.ahead = Some((version.to_string(), dir.to_path_buf()));
        self.wake.ring();
        while !state.stop && state.ahead.as_ref().is_some_and(|(v, _)| v == version) {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Makes the copies that [`make_ahead`](Self::make_ahead) asked for, on the thread.
    fn keep_ahead(&self) {
        loop {
            let (version, dir) = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                // A boot that waits for a copy goes first.
                while state.boots > 0 && !state.stop {
                    state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                match state.ahead.clone() {
                    Some(ahead) if !state.stop => ahead,
                    _ => return,
                }
            };
            if is_in_pieces(&dir) {
                // A start that waits for its own takes the store: this goes on after it.
                if let Some(is_there) = self.come_ahead(&version, &dir) {
                    self.end_ahead(&version, is_there);
                }
                continue;
            }
            let result = match (ImageSupport::from_image_dir(&dir), image_system_disk(&dir)) {
                (Some(support), Some(source)) => {
                    (self.log)(&format!(
                        "direct-mapped: making the system disk copy of {version} before it is the \
                         current image"
                    ));
                    self.store.make_ahead(
                        &version,
                        &source,
                        &support.system_disk,
                        &support.verified_partitions,
                        &mut self.progress_log(&version),
                        &|| self.stopping(),
                        &|| self.boot_waits(),
                    )
                }
                // Nothing to make: the image says so itself once it is started.
                _ => {
                    self.end_ahead(&version, false);
                    continue;
                }
            };
            match result {
                Ok(_) => {
                    (self.log)(&format!(
                        "direct-mapped: the system disk copy of {version} is made, and matches the \
                         image's hash"
                    ));
                    self.let_go_of_compressed(&version, &dir);
                    self.end_ahead(&version, true);
                }
                // For a boot, after which it goes on, or for good.
                Err(Failure::Stopped) => {}
                Err(why) => {
                    (self.log)(&format!(
                        "direct-mapped: the system disk copy of {version} is not made ahead: {why}; \
                         its first start makes it"
                    ));
                    self.end_ahead(&version, false);
                }
            }
        }
    }

    fn end_ahead(&self, version: &str, made: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.ahead.as_ref().is_some_and(|(v, _)| v == version) {
            state.ahead = None;
        }
        if made {
            state.checked.insert(version.to_string());
            state.failed.remove(version);
            state.made_ahead = Some(version.to_string());
        }
        self.changed.notify_all();
    }

    fn boot_waits(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).boots > 0
    }

    /// Says that a boot makes a copy, or no longer does.
    pub(super) fn count_boot(&self, one_more: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if one_more {
            state.boots += 1;
        } else {
            state.boots -= 1;
        }
        self.changed.notify_all();
    }

    /// Tells the thread to look at the current image now: one was installed or replaced, or a
    /// boot found no copy.
    pub fn kick(&self) {
        self.wake.ring();
    }

    /// Ends the thread after what it is doing; an unfinished copy is resumed next time.
    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stop = true;
        self.changed.notify_all();
        self.wake.close();
    }

    pub(super) fn stopping(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stop
    }

    /// The checked copy of the image `version` in `dir` and the image's support for the mode,
    /// for a boot; or why there is none, in which case the thread is told to make the copy.
    pub fn boot_disk(&self, version: &str, dir: &Path) -> Result<(Ready, ImageSupport), String> {
        let support = ImageSupport::from_image_dir(dir).ok_or_else(|| {
            "the image has no direct-mapped system disk this host makes (an image from before \
             the mode, or one made for another format)"
                .to_string()
        })?;
        // A check under way ends by itself, and is what this start needs.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.checking.as_deref() == Some(version) {
            state = (self.changed.wait(state)).unwrap_or_else(|e| e.into_inner());
        }
        if let Some(failed) = state.failed.get(version) {
            return Err(format!(
                "the system disk copy of {version} could not be made: {}",
                failed.why
            ));
        }
        let checked = state.checked.contains(version);
        drop(state);
        match self.store.ready(version, &support.system_disk) {
            Some(ready) if checked => Ok((ready, support)),
            _ => {
                self.kick();
                Err(
                    "the uncompressed copy of the system disk is not made and checked yet; it is \
                     being made in the background"
                        .into(),
                )
            }
        }
    }

    /// The disk of the image `version` in `dir`, which comes in pieces, for a start of the Android of `user`, with
    /// all that a start is known to read. What is missing of that comes now, as part of that start.
    pub fn boot_disk_come(
        &self,
        version: &str,
        dir: &Path,
        user: &str,
    ) -> Result<(Coming, ImageSupport), String> {
        let mut support = ImageSupport::from_image_dir(dir).ok_or_else(|| {
            crate::start_failure::image_problem(&format!(
                "the image {version} has no direct-mapped system disk this host makes"
            ))
        })?;
        self.count_boot(true);
        let disk = self.come(version, dir, user);
        self.count_boot(false);
        let disk = disk.map_err(|why| match why {
            Failure::Stopped => {
                format!("the service stopped while the system disk of {version} came")
            }
            Failure::Mismatch(why) => crate::start_failure::not_verified(&why),
            why => format!("the system disk of {version} cannot be started from: {why}"),
        })?;
        // Its super partition is where its own files are.
        support.system_disk.super_bytes = disk.published.super_bytes;
        Ok((disk, support))
    }

    pub(super) fn come(&self, version: &str, dir: &Path, user: &str) -> Result<Coming, Failure> {
        let started = Instant::now();
        let come = || {
            self.store.come(
                version,
                dir,
                &self.remotes,
                (self.reconnects)(user),
                &mut self.progress_log(version),
                &|| self.stopping(),
            )
        };
        let coming = match come() {
            // What nobody uses goes before Android does without a start.
            Err(Failure::NoRoom(room)) if self.store.make_room(&self.remotes, room.bytes) > 0 => {
                come()?
            }
            came => came?,
        };
        (self.log)(&format!(
            "direct-mapped: {} has what a start reads after {:.1} s; the rest comes as Android reads it",
            coming.ready.path.display(),
            started.elapsed().as_secs_f64()
        ));
        self.users().insert(version.to_owned(), user.to_owned());
        self.say_what_waits(&coming.by);
        self.look_after(version, dir, &coming.by);
        self.get_needed(version, dir, &coming)?;
        self.tell();
        Ok(coming)
    }

    /// Who Android runs for from the image `version`, for whether their computer has a connection.
    fn users(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.users.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Looks after the apps of the image `version` in `dir`, whose disk `by` brings: they go when nobody uses them, and
    /// when the host's disk is full. Those of the images that nothing runs from go first then.
    fn look_after(&self, version: &str, dir: &Path, by: &Arc<Bringing>) {
        let told = Arc::clone(&self.told);
        let tell = move || ring(&told);
        let apps = (self.store).apps(version, dir, &self.remotes, Box::new(tell));
        let apps = Arc::new(apps.with_upkeep(&self.upkeep));
        let looks = feature_store::look_after(Arc::clone(&apps) as Arc<dyn Home>, by);
        self.upkeep.has(version, looks.clone());
        by.on_full({
            let (store, remotes) = (self.store.clone(), Arc::clone(&self.remotes));
            let (looks, log) = (looks.clone(), Arc::clone(&self.log));
            move |bytes| {
                let of_others = store.make_room(&remotes, bytes);
                let is_made = of_others >= bytes || looks.make_room(bytes - of_others);
                log(&format!(
                    "direct-mapped: the disk is full; {} what nobody uses of Android's system",
                    match is_made || of_others > 0 {
                        true => "room is made with",
                        false => "nothing is left to go of",
                    }
                ));
                is_made || of_others > 0
            }
        });
        let looked = Looked {
            apps,
            looks,
            by: Arc::downgrade(by),
        };
        let mut all = self.looked.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(version.to_owned(), looked);
    }

    /// Has all come that some start of Android may need, after what somebody waits for, and keeps it: two starts do not
    /// read the same, and the next one may have no connection.
    fn get_needed(&self, version: &str, dir: &Path, coming: &Coming) -> Result<(), Failure> {
        let pieces = coming.by.pieces();
        let kept = pieces.keep(&coming.needed, true);
        kept.map_err(|why| Failure::Failed(format!("noting what stays of the disk: {why}")))?;
        let left = match coming.needed.is_empty() {
            true => self.store.missing(version, dir).unwrap_or_default(),
            // Known without another look at the index: each of these has something in it.
            false => {
                let here = pieces.here();
                let missing = coming.needed.iter().filter(|piece| !here.has(**piece));
                missing.copied().collect()
            }
        };
        let apps = (self.store).apps(version, dir, &self.remotes, Box::new(|| {}));
        let of_apps = apps.comes(pieces);
        let is_all = left.is_empty();
        self.lock_left().insert(version.to_owned(), left.clone());
        let waits = self.fetch_of(version);
        let waits = move || waits.as_ref().and_then(Weak::upgrade);
        if is_all {
            if let Some(waits) = waits() {
                waits.is_over();
            }
            coming.by.have(of_apps.into_iter());
            return Ok(());
        }
        if let Some(waits) = waits() {
            let (all_left, by) = (Arc::clone(&self.left), Arc::downgrade(&coming.by));
            let version = version.to_owned();
            waits.retry_with(Box::new(move || {
                let left = all_left.lock().unwrap_or_else(|e| e.into_inner());
                let left = left.get(&version).cloned().unwrap_or_default();
                if let Some(by) = by.upgrade() {
                    by.try_again();
                    by.have(left.into_iter());
                }
            }));
        }
        let (all_left, by) = (Arc::clone(&self.left), Arc::downgrade(&coming.by));
        let (log, told) = (Arc::clone(&self.log), Arc::clone(&self.told));
        let (version, dir) = (version.to_owned(), dir.to_owned());
        let store = self.store.clone();
        coming.by.on_came(move || {
            let Some(by) = by.upgrade() else {
                return;
            };
            {
                let mut all_left = all_left.lock().unwrap_or_else(|e| e.into_inner());
                let Some(left) = all_left.get_mut(&version).filter(|left| !left.is_empty()) else {
                    return;
                };
                left.retain(|piece| !by.pieces().has(*piece));
                if !left.is_empty() {
                    let left = left.clone();
                    drop(all_left);
                    if let Some(waits) = waits() {
                        let has_room = || store.has_room(left.len() as u64 * PIECE);
                        waits.rest(store.to_get_of(&version, &dir, &left), &by, has_room);
                    }
                    return;
                }
            }
            if let Err(why) = by.pieces().sync() {
                log(&format!("direct-mapped: the system disk is not written yet: {why}"));
            }
            log(&format!(
                "direct-mapped: all that a start of {version} may need is here; Android starts without a connection"
            ));
            if let Some(waits) = waits() {
                waits.is_over();
            }
            ring(&told);
        });
        // Where nobody says which those are, all of the disk would come for it.
        let left = left.into_iter().filter(|_| !coming.needed.is_empty());
        // The apps after what a start may need.
        coming.by.have(left.chain(of_apps));
        Ok(())
    }

    /// How many bytes are still to come of the image `version` in `dir`, whose disk comes in pieces, before Android
    /// starts without a connection. None once it does.
    pub(super) fn left_of(&self, version: &str, dir: &Path) -> Option<u64> {
        let known = self.lock_left().get(version).map(BTreeSet::len);
        let left = match known {
            Some(left) => left,
            // Nobody changes the disk before a start, which says it anew.
            None => {
                let missing = self.store.missing(version, dir)?;
                let mut all_left = self.lock_left();
                all_left.entry(version.to_owned()).or_insert(missing).len()
            }
        };
        (left > 0).then_some(left as u64 * PIECE)
    }

    /// As [`Store::to_get`].
    pub(super) fn to_get(&self, version: &str, dir: &Path) -> (u64, u64) {
        self.store.to_get(version, dir, &self.remotes)
    }

    pub(super) fn fetches(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, Weak<getting::Shared>>> {
        self.fetches.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_left(&self) -> std::sync::MutexGuard<'_, Left> {
        self.left.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes down what Android waited for: a start that stands still for that looks like one that stands still for
    /// anything else.
    fn say_what_waits(&self, by: &Bringing) {
        let log = Arc::clone(&self.log);
        by.on_stream(move |went| {
            if went.came < went.pieces {
                log(&format!(
                    "direct-mapped: {} of {} pieces of the system disk came; {} were waited for, the first of them piece {}",
                    went.came,
                    went.pieces,
                    went.waited,
                    went.first_waited.map_or("-".into(), |piece| piece.to_string())
                ));
            }
        });
    }

    /// Whether all that a start needs of the image `version` in `dir`, which comes in pieces, is there.
    pub(super) fn is_there_in_pieces(&self, version: &str, dir: &Path) -> bool {
        self.store.has_come(version, dir)
    }

    pub(super) fn say(&self, what: &str) {
        (self.log)(what);
    }

    /// Has what a start reads come of the image `version` in `dir` before that start.
    pub(super) fn come_for(
        &self,
        version: &str,
        dir: &Path,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        self.come_before(version, dir, false, progress, stop)
    }

    fn come_before(
        &self,
        version: &str,
        dir: &Path,
        all: bool,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let mut log = self.progress_log(version);
        let mut both = |so_far: &Progress| {
            log(so_far);
            progress(so_far);
        };
        let came = (self.store).come_ahead(version, dir, &self.remotes, all, &mut both, stop);
        if came.is_ok() {
            self.tell();
        }
        came
    }

    /// Has what a start reads come of the image `version` in `dir` before one needs it, on the thread. Whether it
    /// is there, or `None` when it was stopped for a start or for good.
    fn come_ahead(&self, version: &str, dir: &Path) -> Option<bool> {
        // A start that waits for it goes on with it itself.
        let stops = || self.stopping() || self.boot_waits();
        // With all that a start may need, so that the first one waits for nothing.
        match self.come_before(version, dir, true, &mut |_| {}, &stops) {
            Ok(()) => Some(true),
            Err(Failure::Stopped) => None,
            Err(why) => {
                (self.log)(&format!(
                    "direct-mapped: the system disk of {version} does not come ahead: {why}; the next start of \
                     Android asks for it again"
                ));
                self.mark_failed(version, &why);
                Some(false)
            }
        }
    }

    /// Makes the copy of the image `version` in `dir` again, now, for a boot whose check found
    /// the copy does not pass while the image's own disk does
    /// (`dsa_host_core::verified_boot::Verifier::verify_remaking`). It runs on the caller's thread,
    /// as part of that start, after whatever the background thread is doing with the store.
    /// A copy that cannot be made stops that start; the next one tries again
    /// ([`DirectMappedImages::boot_disk_made`]).
    pub fn remake(&self, version: &str, dir: &Path) -> Result<(), String> {
        self.make_now(
            version,
            dir,
            "did not pass verified boot while the image's own disk did",
        )
    }

    /// The checked copy of the image `version` in `dir` and the image's support for it, for a
    /// boot that has no other disk to start from: a kernel that is a program of the host reads
    /// only the copy. A copy that is not made yet, or could not be made earlier, is made now, on
    /// the caller's thread, as part of that start.
    pub fn boot_disk_made(
        &self,
        version: &str,
        dir: &Path,
    ) -> Result<(Ready, ImageSupport), String> {
        match self.boot_disk(version, dir) {
            Ok(found) => return Ok(found),
            Err(why) if self.has_failed_for_good(version) => return Err(why),
            Err(_) => {}
        }
        if self.has_only_disk(dir) {
            self.check_only_disk(version, dir)?;
        } else {
            self.make_missing(version, dir)?;
            // The compressed disk goes, where the copy is to be the only one.
            self.kick();
        }
        self.boot_disk(version, dir)
    }

    /// Checks the one system disk of the image `version` in `dir` for a boot, unless the background
    /// thread did while the boot waited for the store.
    fn check_only_disk(&self, version: &str, dir: &Path) -> Result<(), String> {
        let support = ImageSupport::from_image_dir(dir).ok_or_else(|| {
            crate::start_failure::image_problem(&format!(
                "the image {version} has no direct-mapped system disk this host makes"
            ))
        })?;
        let stop = || self.stopping();
        let checked = self.store.verify_unless(
            version,
            &support.system_disk,
            &mut self.progress_log(version),
            &stop,
            &|| self.is_checked(version),
            &|| self.mark_checked(version),
        );
        match checked {
            Ok(None | Some(true)) => Ok(()),
            Ok(Some(false)) => Err(crate::start_failure::not_verified(&self.lose(version, dir))),
            Err(Failure::Stopped) => Err(format!(
                "the service stopped while the system disk of {version} was checked"
            )),
            Err(why) => Err(format!("checking the system disk of {version}: {why}")),
        }
    }

    /// Makes the copy of the image `version` in `dir` for a boot that has no other disk, unless
    /// the background thread made and checked it while the boot waited for the store; a copy
    /// that is there but not checked by this run is checked instead of made again.
    fn make_missing(&self, version: &str, dir: &Path) -> Result<(), String> {
        let log = &self.log;
        let support = ImageSupport::from_image_dir(dir).ok_or_else(|| {
            crate::start_failure::image_problem(&format!(
                "the image {version} has no direct-mapped system disk this host makes"
            ))
        })?;
        let source = image_system_disk(dir).ok_or_else(|| {
            crate::start_failure::image_problem(&format!(
                "the image {version} has no system disk to copy"
            ))
        })?;
        log(&format!(
            "direct-mapped: the system disk copy of {version} is not made and checked yet; \
             this start makes it from {}, or what is left of it",
            source.display()
        ));
        let started = Instant::now();
        let stop = || self.stopping();
        self.count_boot(true);
        let result = self.store.make_unless_there(
            version,
            &source,
            &support.system_disk,
            &support.verified_partitions,
            &mut self.progress_log(version),
            &stop,
            &|| self.is_checked(version),
            &|| self.mark_checked(version),
        );
        self.count_boot(false);
        match result {
            Ok((ready, made)) => {
                log(&format!(
                    "direct-mapped: {} {} for this start in {:.0} s; it matches the image's hash",
                    ready.path.display(),
                    if made {
                        "made"
                    } else {
                        "was already there and checked"
                    },
                    started.elapsed().as_secs_f64()
                ));
                Ok(())
            }
            Err(Failure::Stopped) => Err(format!(
                "the service stopped while the system disk copy of {version} was made"
            )),
            Err(why) => {
                self.mark_failed(version, &why);
                Err(format!(
                    "the system disk copy of {version} cannot be made: {why}"
                ))
            }
        }
    }

    fn is_checked(&self, version: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.checked.contains(version)
    }

    fn has_failed_for_good(&self, version: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .failed
            .get(version)
            .is_some_and(|failed| failed.for_good)
    }

    /// Makes the copy of the image `version` in `dir` now; `because` says why, for the log.
    fn make_now(&self, version: &str, dir: &Path, because: &str) -> Result<(), String> {
        let log = &self.log;
        let support = ImageSupport::from_image_dir(dir).ok_or_else(|| {
            crate::start_failure::image_problem(&format!(
                "the image {version} has no direct-mapped system disk this host makes"
            ))
        })?;
        let source = image_system_disk(dir).ok_or_else(|| {
            crate::start_failure::image_problem(&format!(
                "the image {version} has no system disk to copy"
            ))
        })?;
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.checked.remove(version);
        }
        log(&format!(
            "direct-mapped: the system disk copy of {version} {because}; making it from {} \
             before Android starts",
            source.display()
        ));
        self.set_checking(Some(version));
        let started = Instant::now();
        let stop = || self.stopping();
        let result = self.store.remake(
            version,
            &source,
            &support.system_disk,
            &support.verified_partitions,
            &mut self.progress_log(version),
            &stop,
        );
        self.set_checking(None);
        match result {
            Ok(ready) => {
                log(&format!(
                    "direct-mapped: made {} again in {:.0} s; it matches the image's hash",
                    ready.path.display(),
                    started.elapsed().as_secs_f64()
                ));
                self.mark_checked(version);
                Ok(())
            }
            Err(Failure::Stopped) => Err(format!(
                "the service stopped while the system disk copy of {version} was made again"
            )),
            Err(why) => {
                self.mark_failed(version, &why);
                Err(format!(
                    "the system disk copy of {version} cannot be made again: {why}"
                ))
            }
        }
    }

    fn run(&self, current: &CurrentImage) {
        let mut seen = 0;
        while !self.stopping() {
            let wanted = current();
            if let Some(wanted) = &wanted {
                self.keep(wanted);
                for (version, dir) in std::iter::once(&wanted.current).chain(&wanted.before) {
                    if self.is_checked(version) {
                        self.let_go_of_compressed(version, dir);
                    }
                }
            }
            let now = wanted.as_ref().map(|wanted| &wanted.current);
            let now = now.map(|(version, dir)| (version.as_str(), dir.as_path()));
            for removed in self.store.remove_gone_pieces(now) {
                (self.log)(&format!(
                    "direct-mapped: removed {}, the system disk of an image that is gone",
                    removed.display()
                ));
            }
            for removed in self.store.remove_gone() {
                (self.log)(&format!(
                    "direct-mapped: removed {}, the system disk of an image that is gone",
                    removed.display()
                ));
            }
            self.keep_ahead();
            self.upkeep.catch_up();
            if !self.wake.wait(&mut seen) {
                return;
            }
        }
    }

    /// Makes sure a checked copy of the current image is there, and that a good one of the image
    /// before it stays.
    fn keep(&self, wanted: &Wanted) {
        let log = &self.log;
        let (version, dir) = &wanted.current;
        // One made ahead stays until it is the current image's.
        let ahead = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.made_ahead.as_ref() == Some(version) {
                state.made_ahead = None;
            }
            let asked = state.ahead.as_ref().map(|(ahead, _)| ahead.clone());
            [asked, state.made_ahead.clone()]
        };
        let mut kept = vec![version.as_str()];
        kept.extend(wanted.before.as_ref().map(|(before, _)| before.as_str()));
        kept.extend(ahead.iter().flatten().map(String::as_str));
        for removed in self.store.remove_others(&kept) {
            log(&format!(
                "direct-mapped: removed {}, the copy of an image that was replaced",
                removed.display()
            ));
        }
        if is_in_pieces(dir) {
            let is_done = {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.failed.contains_key(version)
            };
            // A start that waits for it has it come itself.
            if !is_done && !self.boot_waits() {
                self.come_ahead(version, dir);
            }
            return;
        }
        let Some(support) = ImageSupport::from_image_dir(dir) else {
            // Nothing to make.
            return;
        };
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.checked.contains(version) || state.failed.contains_key(version) {
                return;
            }
        }
        let expected = &support.system_disk;
        let there = self.store.ready(version, expected).is_some();
        // Starts use the image before this one until this one's copy is there, which takes
        // minutes, so that one is checked first.
        if let Some((before, dir)) = wanted.before.as_ref().filter(|_| !there) {
            if let Some(support) = ImageSupport::from_image_dir(dir) {
                if !self.is_checked(before) {
                    match self.check(before, &support.system_disk) {
                        Check::Stopped => return,
                        Check::Gone if self.has_only_disk(dir) => {
                            self.lose(before, dir);
                        }
                        _ => {}
                    }
                }
            }
        }
        // A copy an earlier run made is checked again before any boot uses it.
        match self.check(version, expected) {
            Check::Good | Check::Stopped => return,
            // That says nothing against the image's one disk: the next start of Android checks it.
            Check::Unread if self.has_only_disk(dir) => return,
            Check::Unread | Check::Gone => {}
        }
        let stop = || self.stopping();
        let Some(source) = image_system_disk(dir) else {
            if self.only_disk_of(dir).is_some() {
                self.lose(version, dir);
                return;
            }
            log(&format!(
                "direct-mapped: the image {version} has no system disk to copy"
            ));
            return;
        };
        // The estimate the log starts with: reading the image's disk and writing the copy
        // at a laptop SSD's few hundred MB/s, then reading the copy again to check it.
        let total = expected.bytes;
        log(&format!(
            "direct-mapped: making the uncompressed system disk of {version} from {}: {} to \
             write into {} (about {} more on this disk than the image), then checked against \
             the image's hash; it runs in the background at low priority, and {}",
            source.display(),
            gigabytes(total),
            self.store.folder().display(),
            gigabytes(total.saturating_sub(std::fs::metadata(&source).map_or(0, |m| m.len()))),
            match &wanted.before {
                Some((before, _)) => format!("Android starts from {before} until it is there"),
                None => "a start of Android waits for it".into(),
            },
        ));
        let started = Instant::now();
        let result = self.store.produce_then(
            version,
            &source,
            expected,
            &support.verified_partitions,
            &mut self.progress_log(version),
            &stop,
            &|| self.boot_waits(),
            &|| self.mark_checked(version),
        );
        match result {
            Ok(ready) => {
                log(&format!(
                    "direct-mapped: made {} ({}) in {:.0} s; it matches the image's hash, and \
                     the next start of Android maps it",
                    ready.path.display(),
                    gigabytes(ready.disk_bytes),
                    started.elapsed().as_secs_f64()
                ));
            }
            Err(Failure::Stopped) => log(&format!(
                "direct-mapped: stopped making the system disk of {version} after {:.0} s; the \
                 start of Android that waits for it, or the next start of the service, goes on \
                 with it",
                started.elapsed().as_secs_f64()
            )),
            Err(failure) => {
                log(&match &failure {
                    Failure::Mismatch(why) => format!(
                        "direct-mapped: the system disk made for {version} does not match the \
                         image's hash, twice ({why}); Android cannot start from this image"
                    ),
                    why => format!(
                        "direct-mapped: the system disk of {version} cannot be made: {why}; the \
                         next start of Android tries again"
                    ),
                });
                self.mark_failed(version, &failure);
            }
        }
    }

    /// Checks the copy of `version` an earlier run made, if there is one, before any boot uses it.
    fn check(&self, version: &str, expected: &SystemDisk) -> Check {
        if !self.store.path(version).exists() {
            return Check::Gone;
        }
        let log = &self.log;
        self.set_checking(Some(version));
        let started = Instant::now();
        let result = self.store.verify_unless(
            version,
            expected,
            &mut self.progress_log(version),
            &|| self.stopping(),
            &|| self.is_checked(version),
            &|| self.mark_checked(version),
        );
        self.set_checking(None);
        match result {
            // A boot made and checked it while this thread waited for the store.
            Ok(None) => Check::Good,
            Ok(Some(true)) => {
                log(&format!(
                    "direct-mapped: the system disk copy of {version} matches the image's hash \
                     (checked in {:.1} s)",
                    started.elapsed().as_secs_f64()
                ));
                Check::Good
            }
            Ok(Some(false)) => {
                log(&format!(
                    "direct-mapped: the system disk copy of {version} does not match the image's \
                     hash; it was removed"
                ));
                Check::Gone
            }
            Err(Failure::Stopped) => Check::Stopped,
            Err(why) => {
                log(&format!(
                    "direct-mapped: checking the system disk copy of {version}: {why}"
                ));
                Check::Unread
            }
        }
    }

    fn progress_log(&self, version: &str) -> impl FnMut(&Progress) + '_ {
        let version = version.to_string();
        let started = Instant::now();
        let mut last = Instant::now();
        move |progress: &Progress| {
            let done = progress.done >= progress.total;
            if !done && last.elapsed() < LOG_EVERY {
                return;
            }
            last = Instant::now();
            let percent = (progress.done as u128 * 100)
                .checked_div(progress.total as u128)
                .unwrap_or(100);
            let elapsed = started.elapsed().as_secs_f64();
            let rate = progress.done as f64 / elapsed.max(0.001);
            let left = (progress.total.saturating_sub(progress.done)) as f64 / rate.max(1.0);
            (self.log)(&format!(
                "direct-mapped: {} the system disk of {version}: {percent}% ({} of {}), \
                 {elapsed:.0} s so far, about {left:.0} s to go",
                progress.phase,
                gigabytes(progress.done),
                gigabytes(progress.total),
            ));
        }
    }

    fn set_checking(&self, version: Option<&str>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.checking = version.map(str::to_string);
        self.changed.notify_all();
    }

    fn mark_checked(&self, version: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.checked.insert(version.to_string());
        state.failed.remove(version);
        self.changed.notify_all();
        drop(state);
        self.tell();
    }

    /// Tells who follows the image store that a copy was made, or could not be.
    fn tell(&self) {
        ring(&self.told);
    }

    fn mark_failed(&self, version: &str, failure: &Failure) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.failed.insert(
            version.to_string(),
            Failed {
                why: failure.to_string(),
                for_good: matches!(failure, Failure::Mismatch(_)),
                room: match failure {
                    Failure::NoRoom(room) => Some(room.clone()),
                    _ => None,
                },
            },
        );
        self.changed.notify_all();
        drop(state);
        self.tell();
    }

    /// Waits until the copy of `version` is checked, the thread gave up on it, or `timeout`
    /// passed; for tests and for the measurement. Returns whether it is checked.
    pub fn wait_checked(&self, version: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if state.checked.contains(version) {
                return true;
            }
            if state.failed.contains_key(version) || Instant::now() >= deadline {
                return false;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl StartCopies for DirectMappedImages {
    fn is_there(&self, version: &str, dir: &Path) -> bool {
        if is_in_pieces(dir) {
            return self.store.has_come(version, dir);
        }
        ImageSupport::from_image_dir(dir)
            .is_some_and(|support| self.store.ready(version, &support.system_disk).is_some())
    }

    fn missing_room(&self, version: &str) -> Option<MissingRoom> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.failed.get(version)?.room.clone()
    }

    fn still_to_come(&self, version: &str, dir: &Path) -> Option<u64> {
        is_in_pieces(dir)
            .then(|| self.left_of(version, dir))
            .flatten()
    }

    fn absent(&self, version: &str, dir: &Path, package: &str) -> Option<Absent> {
        if !is_in_pieces(dir) {
            return None;
        }
        let user = self.users().get(version).cloned()?;
        let apps = (self.store).apps(version, dir, &self.remotes, Box::new(|| {}));
        let bytes = apps.absent(package).ok()??;
        let reconnects = (self.reconnects)(&user);
        Some(Absent { bytes, reconnects })
    }

    fn has_started(&self, version: &str) {
        let mut all = self.looked.lock().unwrap_or_else(|e| e.into_inner());
        let looked = all.remove(version);
        drop(all);
        let Some(looked) = looked else {
            return;
        };
        let Some(by) = looked.by.upgrade() else {
            return;
        };
        let (log, name) = (Arc::clone(&self.log), version.to_owned());
        // It waits for the kernel.
        let begun = std::thread::Builder::new()
            .name("dsa-started".into())
            .spawn(move || {
                match looked.apps.keep_started(&by) {
                    Ok(0) => {}
                    Ok(new) => log(&format!(
                        "direct-mapped: Android {name} started; {new} more pieces of its system stay for the next start"
                    )),
                    Err(why) => log(&format!(
                        "direct-mapped: what the start of Android {name} read is not noted, and may go: {why}"
                    )),
                }
                looked.looks.look();
            });
        if let Err(why) = begun {
            (self.log)(&format!(
                "direct-mapped: what the start of Android read is not noted, and may go: {why}"
            ));
        }
    }

    fn try_again(&self, version: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.failed.get(version).is_some_and(|f| !f.for_good) {
            state.failed.remove(version);
        }
        drop(state);
        self.kick();
    }
}

/// Makes the system disk Android runs from of the image an installer just put into the store in
/// `root`, and lets go of the compressed one it brought, so the first start finds it made. The
/// installer waits for it, so it is written as for a boot that does. An image older than the one the
/// store starts from is left as it is: no start uses it. The service does what this leaves undone.
pub fn ready_installed_image(
    disks: &Store,
    root: &Path,
    image: &crate::update::policy::InstalledImage,
    log: &dyn Fn(&str),
) -> Result<(), String> {
    let dir = root.join("images").join(&image.version);
    let (Some(support), Some(source)) =
        (ImageSupport::from_image_dir(&dir), image_system_disk(&dir))
    else {
        return Ok(());
    };
    let newer = std::fs::read(root.join("state.json"))
        .ok()
        .and_then(|text| serde_json::from_slice::<crate::update::store::State>(&text).ok())
        .is_some_and(|state| state.current.order() > image.order());
    if newer {
        return Ok(());
    }
    let started = Instant::now();
    let (ready, _) = disks
        .make_unless_there(
            &image.version,
            &source,
            &support.system_disk,
            &support.verified_partitions,
            &mut |_| {},
            &|| false,
            &|| false,
            &|| {},
        )
        .map_err(|why| format!("making the system disk of {}: {why}", image.version))?;
    let freed = disks.keep_only(&image.version, &dir, &ready)?;
    log(&format!(
        "{} is the system disk of {}, made in {:.0} s; the compressed one ({}) is removed",
        ready.path.display(),
        image.version,
        started.elapsed().as_secs_f64(),
        gigabytes(freed)
    ));
    Ok(())
}

/// The images to keep the copies of: the update store's current one, with the one before it
/// ([`ImageStore::image_before`]), else the one in the folder the configuration names.
pub fn current_image(
    store: Option<Arc<ImageStore>>,
    configured_dir: Option<PathBuf>,
) -> CurrentImage {
    Box::new(move || {
        let Some(store) = &store else {
            let dir = configured_dir.clone()?;
            return Some(Wanted {
                current: (image_version(&dir)?, dir),
                before: None,
            });
        };
        let folder_of = |version: String| {
            let dir = store.image_dir(&version);
            (version, dir)
        };
        let state = store.state().ok()?;
        let before = store.image_before(&state).ok()?;
        Some(Wanted {
            current: folder_of(state.current.version),
            before: before.map(|image| folder_of(image.version)),
        })
    })
}
