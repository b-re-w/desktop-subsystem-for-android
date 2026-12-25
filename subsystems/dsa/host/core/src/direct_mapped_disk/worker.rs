//! The service's maker of direct-mapped system disks: one background thread for the whole
//! service, which every user's boot asks for the current image's copy.
//!
//! When the service starts, and again each time the image store changed
//! ([`DirectMappedImages::follow`]) or a boot found no copy, the thread looks at the current image.
//! It sleeps until then. A copy made by an earlier run is checked byte by byte against the image's
//! hash first, since the file could have changed while the service was not running; one that is
//! missing, unfinished or wrong is made (resuming an unfinished one) and checked. Copies of other
//! images are removed. It runs at the lowest priority the host offers, so the user's Android and
//! the desktop go first.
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
//! ([`DirectMappedImages::boot_disk`]). Until then it starts with the image's own disk, as a
//! boot outside the mode does, and Android is never kept waiting for the copy: at most for the
//! end of a check already under way.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use super::{Failure, Progress, Ready, Store};
use crate::direct_mapped::ImageSupport;
use crate::queue::Bell;
use crate::update::store::ImageStore;

/// What the thread asks for the image the next boot starts from: its version and folder.
pub type CurrentImage = Box<dyn Fn() -> Option<(String, PathBuf)> + Send + Sync>;
/// Where the thread writes what it did.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// How long a boot waits for a check already under way.
const WAIT_FOR_CHECK: Duration = Duration::from_secs(20);
/// How often progress is written to the log.
const LOG_EVERY: Duration = Duration::from_secs(15);

#[derive(Default)]
struct State {
    stop: bool,
    /// Versions whose copy this run checked.
    checked: HashSet<String>,
    /// The version whose copy is being checked now.
    checking: Option<String>,
    /// Versions whose copy cannot be made here (another format, a disk this host cannot copy),
    /// with the reason, so they are not tried again until the service restarts.
    failed: HashSet<String>,
    /// An image that is not the current one yet, and its folder, whose copy is asked for.
    ahead: Option<(String, PathBuf)>,
    /// The version whose copy was made ahead; the copies of others go once it is the current one.
    made_ahead: Option<String>,
    /// How many boots make a copy, or wait to: the thread leaves the store to them.
    boots: usize,
}

/// The maker of direct-mapped system disks; see the module.
pub struct DirectMappedImages {
    store: Store,
    state: Mutex<State>,
    changed: Condvar,
    /// Wakes the thread to look at the current image.
    wake: Bell,
    log: Log,
    /// The images whose copy is their one system disk.
    only: OnceLock<Weak<ImageStore>>,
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
            log,
            only: OnceLock::new(),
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
                "direct-mapped: the disk maker could not start ({why}); Android boots with \
                 the image's own disks"
            ));
        }
        images
    }

    /// The store the copies are kept in.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Has the thread look at the current image each time `store` changes, whoever changed it:
    /// a downloaded image, one installed by hand, or the way back to the image before. An image
    /// that `store` downloaded becomes current once its copy is made, or cannot be made.
    pub fn follow(self: &Arc<Self>, store: &ImageStore) {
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
        if image_system_disk(dir).is_some() || self.only_disk_of(dir).is_none() {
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
            state.made_ahead = Some(version.to_string());
        }
        self.changed.notify_all();
    }

    fn boot_waits(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).boots > 0
    }

    /// Says that a boot makes a copy, or no longer does.
    fn count_boot(&self, one_more: bool) {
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

    fn stopping(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stop
    }

    /// The checked copy of the image `version` in `dir` and the image's support for the mode,
    /// for a boot; or why this boot starts with the image's own disk, in which case the
    /// thread is told to make the copy.
    pub fn boot_disk(&self, version: &str, dir: &Path) -> Result<(Ready, ImageSupport), String> {
        let support = ImageSupport::from_image_dir(dir).ok_or_else(|| {
            "the image has no direct-mapped system disk this host makes (an image from before \
             the mode, or one made for another format)"
                .to_string()
        })?;
        let deadline = Instant::now() + WAIT_FOR_CHECK;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.checking.as_deref() == Some(version) && Instant::now() < deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if state.failed.contains(version) {
            return Err(format!(
                "the uncompressed copy of {version}'s system disk cannot be made here (the \
                 service log says why)"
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
    /// A copy that cannot be made is not tried again until the service restarts, so that start
    /// and later ones boot the image's own disk.
    pub fn remake(&self, version: &str, dir: &Path) -> Result<(), String> {
        self.make_now(
            version,
            dir,
            "did not pass verified boot while the image's own disk did",
        )
    }

    /// The checked copy of the image `version` in `dir` and the image's support for it, for a
    /// boot that has no other disk to start from: a kernel that is a program of the host reads
    /// only the copy. A copy that is not made yet is made now, on the caller's thread, as part
    /// of that start.
    pub fn boot_disk_made(
        &self,
        version: &str,
        dir: &Path,
    ) -> Result<(Ready, ImageSupport), String> {
        match self.boot_disk(version, dir) {
            Ok(found) => return Ok(found),
            Err(why) if self.has_failed(version) => return Err(why),
            Err(_) => {}
        }
        if image_system_disk(dir).is_none() && self.only_disk_of(dir).is_some() {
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
                self.mark_failed(version);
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

    fn has_failed(&self, version: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.failed.contains(version)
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
                self.mark_failed(version);
                Err(format!(
                    "the system disk copy of {version} cannot be made again: {why}; this start \
                     and later ones use the image's own disk"
                ))
            }
        }
    }

    /// Gives up the copy of the image `version` for this run of the service: a start found it
    /// does not pass and could not make it sound again
    /// (`dsa_host_core::verified_boot::CheckedBoot::OwnDisk`), and boots the image's own disk. Later
    /// starts do the same at once, without making the copy again, until the service restarts.
    /// `why` goes to the log.
    pub fn give_up(&self, version: &str, why: &str) {
        (self.log)(&format!(
            "direct-mapped: {why}; the copy of {version} is not used again until the service \
             restarts"
        ));
        self.mark_failed(version);
    }

    fn run(&self, current: &CurrentImage) {
        let mut seen = 0;
        while !self.stopping() {
            if let Some((version, dir)) = current() {
                self.keep(&version, &dir);
                if self.is_checked(&version) {
                    self.let_go_of_compressed(&version, &dir);
                }
            }
            for removed in self.store.remove_gone() {
                (self.log)(&format!(
                    "direct-mapped: removed {}, the system disk of an image that is gone",
                    removed.display()
                ));
            }
            self.keep_ahead();
            if !self.wake.wait(&mut seen) {
                return;
            }
        }
    }

    /// Makes sure a checked copy of the image `version` in `dir` is there.
    fn keep(&self, version: &str, dir: &Path) {
        let log = &self.log;
        let Some(support) = ImageSupport::from_image_dir(dir) else {
            // Nothing to make; copies of earlier images go.
            for removed in self.store.remove_others(version) {
                log(&format!("direct-mapped: removed {}", removed.display()));
            }
            return;
        };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.failed.contains(version) {
                return;
            }
            if state.checked.contains(version) {
                // Its copy was made while another image was the current one: that one's goes now.
                if state.made_ahead.as_deref() != Some(version) {
                    return;
                }
                state.made_ahead = None;
            }
        }
        for removed in self.store.remove_others(version) {
            log(&format!(
                "direct-mapped: removed {}, the copy of an image that was replaced",
                removed.display()
            ));
        }
        if self.is_checked(version) {
            return;
        }
        let expected = &support.system_disk;
        let stop = || self.stopping();
        // A copy an earlier run made is checked again before any boot uses it.
        if self.store.path(version).exists() {
            self.set_checking(Some(version));
            let started = Instant::now();
            let result = self.store.verify_unless(
                version,
                expected,
                &mut self.progress_log(version),
                &stop,
                &|| self.is_checked(version),
                &|| self.mark_checked(version),
            );
            self.set_checking(None);
            match result {
                // A boot made and checked it while this thread waited for the store.
                Ok(None) => return,
                Ok(Some(true)) => {
                    log(&format!(
                        "direct-mapped: the system disk copy of {version} matches the image's \
                         hash (checked in {:.1} s)",
                        started.elapsed().as_secs_f64()
                    ));
                    return;
                }
                Ok(Some(false)) => log(&format!(
                    "direct-mapped: the system disk copy of {version} does not match the image's \
                     hash; it was removed and is made again"
                )),
                Err(Failure::Stopped) => return,
                Err(why) => {
                    log(&format!(
                        "direct-mapped: checking the system disk copy of {version}: {why}"
                    ));
                    // It could not be read, which says nothing against the image's one disk: the
                    // next start of Android checks it.
                    if image_system_disk(dir).is_none() && self.only_disk_of(dir).is_some() {
                        return;
                    }
                }
            }
        }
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
             the image's hash; it runs in the background at low priority, and Android boots \
             with the image's own disk until it is done",
            source.display(),
            gigabytes(total),
            self.store.folder().display(),
            gigabytes(total.saturating_sub(std::fs::metadata(&source).map_or(0, |m| m.len()))),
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
            Err(Failure::Mismatch(why)) => {
                log(&format!(
                    "direct-mapped: the system disk made for {version} does not match the image's \
                     hash, twice ({why}); Android boots with the image's own disk"
                ));
                self.mark_failed(version);
            }
            Err(Failure::Failed(why)) => {
                log(&format!(
                    "direct-mapped: the system disk of {version} cannot be made: {why}; Android \
                     boots with the image's own disk"
                ));
                self.mark_failed(version);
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
        self.changed.notify_all();
    }

    fn mark_failed(&self, version: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.failed.insert(version.to_string());
        self.changed.notify_all();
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
            if state.failed.contains(version) || Instant::now() >= deadline {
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

/// The image the next boot starts from, for the disk maker: the update store's current one,
/// else the one the configuration names.
pub fn current_image(
    store: Option<Arc<ImageStore>>,
    configured: Option<std::path::PathBuf>,
) -> CurrentImage {
    Box::new(move || {
        let current = crate::update::current::current_image(
            store.as_deref(),
            configured.as_deref().and_then(std::path::Path::parent),
        )
        .ok()?;
        Some((image_version(&current.dir)?, current.dir))
    })
}
