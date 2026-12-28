//! When something of Android's system goes that nobody uses, though nothing of Android runs: the host's own maintenance
//! runs `dsa features tidy` once on that day ([`Maintenance`]), and that has the service do it ([`Upkeep::tidy`]).
//!
//! The service looks for the day as it starts, after an image came or went, and after each look at what is used. Nothing
//! is asked of the host while nothing could go, as with an image that is here whole.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use dsx_files::feature_book::Day;
use dsx_files::feature_store::{self, after, today, Home, Looks};
use dsx_process::maintenance::{Maintenance, Whose};

use super::coming::Remotes;
use super::worker::Log;
use super::Store;

/// What `dsa` is told for this.
const WORDS: [&str; 2] = ["features", "tidy"];

/// The run of `dsa` that a host's maintenance makes for the service, which knows it by `name`: with the program beside
/// the service's own, and the day it asked for noted in `folder`.
pub fn run_of(name: &str, whose: Whose, folder: &Path) -> Result<Maintenance, String> {
    let own = std::env::current_exe().map_err(|why| why.to_string())?;
    let dsa = format!("dsa{}", std::env::consts::EXE_SUFFIX);
    Ok(Maintenance {
        name: name.to_owned(),
        whose,
        what: "Remove what no program used for long of Android's system from the disk",
        program: own.with_file_name(dsa),
        arguments: WORDS.map(str::to_owned).into(),
        note: folder.join(NOTE),
    })
}

/// The name of the file that notes the day.
pub const NOTE: &str = "unused-features-day";

/// Looks after the days for the images of a store.
pub(super) struct Upkeep {
    store: Store,
    remotes: Remotes,
    log: Log,
    run: OnceLock<Maintenance>,
    /// What looks after each image that Android runs from, by its version.
    looks: Mutex<HashMap<String, Looks>>,
    /// Held while the host is asked: what is older never comes last.
    asks: Mutex<()>,
}

impl Upkeep {
    pub(super) fn new(store: Store, remotes: Remotes, log: Log) -> Arc<Self> {
        Arc::new(Self {
            store,
            remotes,
            log,
            run: OnceLock::new(),
            looks: Mutex::default(),
            asks: Mutex::default(),
        })
    }

    pub(super) fn asks_for(&self, run: Maintenance) {
        let _ = self.run.set(run);
    }

    fn looks(&self) -> MutexGuard<'_, HashMap<String, Looks>> {
        self.looks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Android has the disk of the image `version`, whose apps `looks` looks after.
    pub(super) fn has(&self, version: &str, looks: Looks) {
        self.looks().insert(version.to_owned(), looks);
    }

    /// The next day on which something of any image goes, or is to be looked at before that.
    pub(super) fn next_day(&self) -> Option<Day> {
        let images = self.store.images(&self.remotes);
        let days = images.iter().filter_map(|(_, apps)| {
            let after = after(apps)?;
            apps.book().ok()??.next_day(after)
        });
        days.min()
    }

    /// Has the host run `dsa` on the next day on which something goes, or never.
    pub(super) fn follow(&self) {
        let Some(run) = self.run.get() else {
            return;
        };
        let _one = self.asks.lock().unwrap_or_else(PoisonError::into_inner);
        // One that is past is as good as today, and what is due today goes as this is asked.
        let next = self.next_day().map(|day| day.max(today() + 1));
        if let Err(why) = run.follow(next) {
            (self.log)(&format!(
                "direct-mapped: the host's maintenance is not asked: {why}"
            ));
        }
    }

    /// The service starts, or an image came or went: what was due meanwhile goes, and the host is asked for the next day.
    pub(super) fn catch_up(&self) {
        if self.run.get().is_none() {
            return;
        }
        if self.next_day().is_some_and(|day| day <= today()) {
            if let Err(why) = self.tidy_all() {
                (self.log)(&format!("direct-mapped: {why}"));
            }
        }
        self.follow();
    }

    /// Has go what nobody used for long, of every image. The host's maintenance asks for this.
    pub(super) fn tidy(&self) -> Result<(), String> {
        let done = self.tidy_all();
        if let Some(run) = self.run.get() {
            let _one = self.asks.lock().unwrap_or_else(PoisonError::into_inner);
            // Whoever asks by hand comes before the day, and that run is asked for again below.
            run.ran()?;
        }
        self.follow();
        done
    }

    fn tidy_all(&self) -> Result<(), String> {
        let mut problems = Vec::new();
        for (version, apps) in self.store.images(&self.remotes) {
            let looks = self.looks().get(&version).cloned();
            let done = match looks.map(|looks| looks.tidy()) {
                Some(Ok(true)) => Ok(()),
                Some(Err(why)) => Err(why),
                // Android has it no more.
                Some(Ok(false)) | None => {
                    self.looks().remove(&version);
                    self.store.while_unused(&version, || -> io::Result<()> {
                        feature_store::Store::own(&apps)?.map_or(Ok(()), |store| store.tidy())
                    })
                }
            };
            if let Err(why) = done {
                problems.push(format!(
                    "what nobody uses of Android {version} stays: {why}"
                ));
            }
        }
        match problems.is_empty() {
            true => Ok(()),
            false => Err(problems.join("; ")),
        }
    }
}
