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
//! Copies of other images are removed. The thread runs at the lowest priority the host offers, so the user's Android and
//! the desktop go first.
//!
//! A boot uses a copy only once this run of the service has checked it
//! ([`DirectMappedImages::boot_disk`]). With no image before the current one to start from, a copy
//! that is not made yet is made as part of that start ([`DirectMappedImages::boot_disk_made`]). A
//! copy that could not be made is tried again by the next start alone: what kept it from being made
//! (a full disk) may be gone by then. The image store asks here which images have their copy
//! ([`StartCopies`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use super::{Failure, MissingRoom, Progress, Ready, Store, SystemDisk};
use crate::direct_mapped::ImageSupport;
use crate::queue::{Bell, Bells};
use crate::update::store::{ImageStore, StartCopies};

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
    /// service restarts.
    failed: HashMap<String, Failed>,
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
    /// It was not, and is gone.
    Gone,
    Stopped,
}

/// The maker of direct-mapped system disks; see the module.
pub struct DirectMappedImages {
    store: Store,
    state: Mutex<State>,
    changed: Condvar,
    /// Wakes the thread to look at the current image.
    wake: Bell,
    /// The bells of the image store followed, rung when a copy was made or could not be.
    told: Mutex<Option<Arc<Bells>>>,
    log: Log,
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
        let images = Arc::new(DirectMappedImages {
            store,
            state: Mutex::default(),
            changed: Condvar::new(),
            wake: Bell::new(),
            told: Mutex::default(),
            log,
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

    /// The store the copies are kept in.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Has the thread look at the current image each time `store` changes, whoever changed it:
    /// a downloaded image, one installed by hand, or the way back to the image before. `store`
    /// learns here which images have the copy a start needs, and tells who follows it when that
    /// changes.
    pub fn follow(self: &Arc<Self>, store: &ImageStore) {
        let copies: Weak<dyn StartCopies> = Arc::downgrade(self) as Weak<dyn StartCopies>;
        let bells = store.start_with(copies);
        *self.told.lock().unwrap_or_else(|e| e.into_inner()) = Some(bells);
        store.ring_on_change(&self.wake);
        // What changed since the thread's first look.
        self.kick();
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

    fn stopping(&self) -> bool {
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
        self.make_missing(version, dir)?;
        self.boot_disk(version, dir)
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
             this start makes it from {} unless it is there once the copy in hand is done",
            source.display()
        ));
        let started = Instant::now();
        let stop = || self.stopping();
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
            if let Some(wanted) = current() {
                self.keep(&wanted);
            }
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
        let mut kept = vec![version.as_str()];
        kept.extend(wanted.before.as_ref().map(|(before, _)| before.as_str()));
        for removed in self.store.remove_others(&kept) {
            log(&format!(
                "direct-mapped: removed {}, the copy of an image that was replaced",
                removed.display()
            ));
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
                    if let Check::Stopped = self.check(before, &support.system_disk) {
                        return;
                    }
                }
            }
        }
        // A copy an earlier run made is checked again before any boot uses it.
        match self.check(version, expected) {
            Check::Good | Check::Stopped => return,
            Check::Gone => {}
        }
        let stop = || self.stopping();
        let Some(source) = image_system_disk(dir) else {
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
                 next start of the service resumes it",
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
                Check::Gone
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
        let told = self.told.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(bells) = told {
            bells.ring();
        }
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
        ImageSupport::from_image_dir(dir)
            .is_some_and(|support| self.store.ready(version, &support.system_disk).is_some())
    }

    fn missing_room(&self, version: &str) -> Option<MissingRoom> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.failed.get(version)?.room.clone()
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
