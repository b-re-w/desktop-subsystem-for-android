//! The apps of an image whose system disk comes in pieces, for who looks after them ([`dsx_files::feature_store`]):
//! each comes as it is used, and goes when the host's disk is full or nobody uses it.
//!
//! What a start of Android needs is no app's and stays, whatever the list of the apps says: the pieces that the index
//! names, those that the host reads itself, and those that a start on this computer read ([`Apps::keep_started`]).
//! Two starts do not read the same, so the last ones are not all among the first. So Android starts without a
//! connection also after room was made.
//!
//! Nothing vouches for the list of the apps. A wrong one costs time alone: what goes is brought again, and is
//! compared with the signed list then.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsx_files::feature_book::Book;
use dsx_files::feature_store::{Home, Own};
use dsx_files::features::{self, Features, Places};
use dsx_files::file_write::replace;
use dsx_files::folder::Bringing;
use dsx_files::pieces::{count, Here, Pieces};

use super::bundles::{Disk, Published};
use super::coming::{disk_of, hosts_own, index, published, Remotes};
use super::files::FEATURES_FILE;

/// The file with the user's choice of what goes by itself, in the folder of the disks: it is for every image.
const RULE_FILE: &str = "unused-features";
/// What is put after the disk's name for the days on which each app was used, and for what starts read.
const USES: &str = ".uses";
const STARTED: &str = ".started";

/// The apps of an image, and its disk.
pub(super) struct Apps {
    name: String,
    /// The image's folder.
    dir: PathBuf,
    /// The disk.
    path: PathBuf,
    /// The folder of the store that has the disks.
    store: PathBuf,
    remotes: Remotes,
    /// Says that something of them is another now.
    tell: Box<dyn Fn() + Send + Sync>,
}

impl Apps {
    pub(super) fn new(
        version: &str,
        dir: &Path,
        path: PathBuf,
        store: &Path,
        remotes: &Remotes,
        tell: Box<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            name: format!("Android {version}"),
            dir: dir.to_owned(),
            path,
            store: store.to_owned(),
            remotes: Arc::clone(remotes),
            tell,
        }
    }

    fn beside(&self, what: &str) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(what);
        name.into()
    }

    fn published(&self) -> io::Result<Published> {
        let none = || io::Error::other(format!("{} is not in pieces", self.name));
        published(&self.dir).ok_or_else(none)
    }

    /// The list of the apps. One that names no piece of this disk is no list of it, and counts as one without apps.
    fn list(&self, pieces: u64) -> io::Result<Features<Vec<u8>>> {
        let read = || -> io::Result<Features<Vec<u8>>> {
            let list = Features::open(std::fs::read(self.dir.join(FEATURES_FILE))?)?;
            let is_of_it = u64::from(list.count()) <= pieces
                && (0..list.count())
                    .all(|one| list.get(one).is_ok_and(|one| one.pieces.end <= pieces));
            match is_of_it {
                true => Ok(list),
                false => Err(io::ErrorKind::InvalidData.into()),
            }
        };
        read().or_else(|_| {
            let places = Places {
                blocks: Vec::new(),
                end: 0,
            };
            Features::open(features::bytes(&[], &places)?)
        })
    }

    /// Whether Android was up from this disk once.
    pub(super) fn was_up(&self) -> bool {
        self.beside(STARTED).exists()
    }

    /// The pieces that starts on this computer read.
    fn started(&self, pieces: u64) -> Here {
        let mut started = Here::none(pieces);
        let said = std::fs::read(self.beside(STARTED)).unwrap_or_default();
        for piece in 0..pieces {
            let byte = said.get((piece / 8) as usize);
            if byte.is_some_and(|byte| byte >> (piece % 8) & 1 != 0) {
                started.set(piece, true);
            }
        }
        started
    }

    /// Android started from the disk, which `by` brings: what it read of it stays from now on, and how many pieces
    /// that is that did not stay before.
    pub(super) fn keep_started(&self, by: &Bringing) -> io::Result<u64> {
        let pieces = by.pieces();
        let (here, kept) = (pieces.here(), pieces.kept());
        let may_go = (0..pieces.count()).filter(|piece| here.has(*piece) && !kept.has(*piece));
        let used = by.rest_all(&may_go.collect::<Vec<_>>())?;
        let used: Vec<u64> = used.into_iter().collect();
        pieces.keep(&used, true)?;
        let mut started = self.started(pieces.count());
        let new = used.iter().filter(|piece| started.set(**piece, true));
        let new = new.count() as u64;
        // Also when nothing is new: that it is there says that Android was up.
        if new > 0 || !self.beside(STARTED).exists() {
            replace(&self.beside(STARTED), started.bytes(), "started-new")?;
        }
        Ok(new)
    }
}

impl Home for Apps {
    fn name(&self) -> &str {
        &self.name
    }

    fn book(&self) -> io::Result<Option<Book>> {
        let Some(published) = published(&self.dir) else {
            return Ok(None);
        };
        let index = index(&self.dir, &published)?;
        let count = count(published.bytes);
        let list = self.list(count)?;
        let mut first = self.started(count);
        let needed = index.needed();
        for piece in (index.first().into_iter())
            .chain(needed.iter().copied())
            .chain(hosts_own(&self.path, published.bytes)?)
        {
            first.set(piece, true);
        }
        if needed.is_empty() {
            // Nobody says what a start may need. So all stays that is no app's.
            let mut of_apps = Here::none(count);
            for one in 0..list.count() {
                for piece in list.get(one)?.pieces {
                    of_apps.set(piece, true);
                }
            }
            let others = (0..count).filter(|piece| !of_apps.has(*piece));
            for piece in others {
                first.set(piece, true);
            }
        }
        let uses = match std::fs::read(self.uses_path()) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => Vec::new(),
            uses => uses?,
        };
        let both = Pieces::look(&self.path, published.bytes)?;
        Book::open(&list, both, first, &uses, published.bytes).map(Some)
    }

    fn find(&self, pieces: &[u64]) -> io::Result<BTreeSet<u32>> {
        let list = self.list(count(self.published()?.bytes))?;
        let mut found = BTreeSet::new();
        for &piece in pieces {
            found.extend(list.find(piece)?);
        }
        Ok(found)
    }

    fn own(&self) -> io::Result<Option<Own>> {
        let Some(published) = published(&self.dir) else {
            return Ok(None);
        };
        let index = index(&self.dir, &published)?;
        let pieces = Pieces::open(&self.path, &index.sums().sum())?;
        let disk: Disk = disk_of(&self.dir, index, &self.remotes)?;
        Ok(Some((pieces, Arc::new(disk))))
    }

    fn keeps_all(&self) -> bool {
        let length = std::fs::metadata(&self.path).map(|about| about.len());
        length.is_ok_and(|length| Pieces::looks_all_kept(&self.path, length).unwrap_or(false))
    }

    fn uses_path(&self) -> PathBuf {
        self.beside(USES)
    }

    fn rule_path(&self) -> PathBuf {
        self.store.join(RULE_FILE)
    }

    fn ends_offline(&self) -> String {
        "the setting that keeps all of Android for use without the internet".to_owned()
    }

    fn tell_changed(&self) {
        (self.tell)();
    }

    /// The service runs whether Android does or not, and looks as Android starts and as its programs end. So nobody
    /// else is asked.
    fn follow(&self) {}
}
