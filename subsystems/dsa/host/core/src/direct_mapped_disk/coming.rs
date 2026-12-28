//! An image whose system disk comes a piece at a time, as Android reads it.
//!
//! Such an image has no `system.vhdx` in its folder. It has the index of the disk's pieces
//! ([`INDEX_FILE`], [`super::bundles`]) and a file that says where the bundles are ([`FROM_FILE`]). The
//! disk is a file of its whole length in the store, `pieces/<version>/system.img`, with the core's list
//! of its pieces and the note of which are there beside it ([`dsx_files::pieces`]). An install gets what
//! a start reads. Every other piece comes from the publisher's server as Android's kernel asks for it
//! ([`Bringing`]).
//!
//! The image's signed `image.json` says what each piece is, and a piece is compared with that before it
//! is put into the disk. The kernel's process compares it once more before the guest has it. The host
//! reads some of the disk itself before a start: the partition table, and the partitions with the
//! verified boot data and the boot images, whose hashes it checks. So all before the super partition
//! and all behind it comes first, whatever the index says of a start.
//!
//! An index without the pieces that a start reads, or with others, costs time and nothing else: each
//! piece that is not there is waited for.
//!
//! An installer for a computer without a connection has the bundles beside the index ([`BUNDLES_FILE`]), all of
//! them or the first ones. A piece of those is made of that file, and nobody is asked for it.
//!
//! What another image's disk on this computer has of a new one's is not asked for again: it is read there, and
//! moved into the new one's as the old image goes ([`super::known`]).
//!
//! Android itself does without no piece: a service of its own that cannot read its program ends the
//! start. So one that is not there is waited for, also while Android starts.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{self, Read as _, Seek as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak};

use dsx_files::bytes::{Bytes, Taker};
use dsx_files::feature_store;
use dsx_files::folder::{Bringing, Reconnects};
use dsx_files::pieces::{count, Pieces, PIECE};
use serde::{Deserialize, Serialize};

use super::apps::Apps;
use super::bundles::{Disk, Index, Published};
use super::known::Known;
use super::only::{from_folder, same_place};
use super::{Failure, MissingRoom, Progress, Ready, Store, RUNS};

/// The index of the pieces, in the image's folder.
pub const INDEX_FILE: &str = "system.pieces.index";
/// Where the bundles are, in the image's folder.
pub const FROM_FILE: &str = "system.pieces.json";
/// The bundles, or the first bytes of them, when the image's folder has them.
pub const BUNDLES_FILE: &str = "system.pieces";
/// The name of the disk in its folder.
const DISK_FILE: &str = "system.img";
/// The file beside the disk that says which image folder it is of.
const IMAGE_NOTE: &str = "image";
/// The folder of those disks in the store.
const FOLDER: &str = "pieces";
/// The partition that has Android's own.
const SUPER: &str = "super";

/// Whether an image may come in pieces. No release has one yet.
const IS_ON: bool = false;
/// Set to `1`, it has the service take an image in pieces before that is so for everyone.
pub const FOR_A_TEST: &str = "DSA_SYSTEM_IN_PIECES";

/// Where the bundles are. Nothing vouches for this: each piece is compared with the signed list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct From {
    pub url: String,
    pub size: u64,
}

/// The bundles where a file has the first bytes of them, and `from` has them all.
struct Beside {
    file: Mutex<Option<fs::File>>,
    length: u64,
    from: Arc<dyn Bytes>,
}

impl Beside {
    fn of(dir: &Path, from: Arc<dyn Bytes>) -> Arc<dyn Bytes> {
        let opened = fs::File::open(dir.join(BUNDLES_FILE));
        let known = opened.and_then(|file| Ok((file.metadata()?.len(), file)));
        match known {
            Ok((length, file)) => Arc::new(Self {
                file: Mutex::new(Some(file)),
                length,
                from,
            }),
            Err(_) => from,
        }
    }

    fn here(&self, part: &Range<u64>) -> Option<Vec<u8>> {
        if part.end > self.length {
            return None;
        }
        let mut bytes = vec![0; usize::try_from(part.end.checked_sub(part.start)?).ok()?];
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let file = file.as_mut()?;
        file.seek(io::SeekFrom::Start(part.start)).ok()?;
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }
}

impl Bytes for Beside {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        match self.here(&(at..at.saturating_add(into.len() as u64))) {
            Some(bytes) => into.copy_from_slice(&bytes),
            None => return self.from.read(at, into),
        }
        Ok(())
    }

    fn read_each(&self, wanted: &[Range<u64>], got: Taker<'_>) -> io::Result<()> {
        let mut done = 0;
        while let Some(part) = wanted.get(done) {
            if let Some(bytes) = self.here(part) {
                got(done, bytes)?;
                done += 1;
                continue;
            }
            // Those that follow and are not here either, in one question.
            let rest = &wanted[done..];
            let far = rest.iter().take_while(|part| part.end > self.length);
            let count = far.count().max(1);
            self.from.read_each(&rest[..count], &mut |number, bytes| {
                got(done + number, bytes)
            })?;
            done += count;
        }
        Ok(())
    }

    fn rest(&self) {
        self.from.rest();
    }

    fn close(&self) {
        *self.file.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.from.close();
    }
}

/// How many of the first bytes of the bundles the image's folder `dir` has.
fn beside_length(dir: &Path) -> u64 {
    let about = fs::metadata(dir.join(BUNDLES_FILE));
    about.map_or(0, |about| about.len())
}

/// Reads what an address holds, in parts.
pub type Remotes = Arc<dyn Fn(&From) -> Arc<dyn Bytes> + Send + Sync>;

/// The disks that a start has: what brings each, and what it is brought from.
pub(super) type Used = Arc<Mutex<UsedDisks>>;
type UsedDisks = HashMap<String, (Weak<Bringing>, Weak<Known>)>;

/// A disk that comes, for a start of Android.
#[derive(Clone)]
pub struct Coming {
    /// The disk's file. Only what came is in it.
    pub ready: Ready,
    pub published: Published,
    /// Brings the rest as the kernel's process asks for it.
    pub by: Arc<Bringing>,
    /// The pieces that some start of Android may need. Those that are not there come after what somebody waits for.
    pub needed: Vec<u64>,
}

impl Coming {
    /// Looks at what the host reads of the disk itself, for a start whose check of that failed, and has each piece
    /// come again that is not the image's. Whether there was one, and all are right now.
    pub fn mend(&self) -> bool {
        let pieces = self.by.pieces();
        let Ok(own) = hosts_own(&self.ready.path, self.ready.disk_bytes) else {
            return false;
        };
        let is_wrong =
            |piece: &u64| pieces.has(*piece) && !matches!(pieces.check(*piece), Ok(true));
        let wrong: Vec<u64> = own.into_iter().filter(is_wrong).collect();
        let is_noted = wrong.iter().all(|piece| pieces.doubt(*piece).is_ok());
        !wrong.is_empty() && is_noted && self.by.get_now(&wrong).is_ok()
    }
}

/// Whether the image in `dir` is one whose system disk comes in pieces, and this host takes it so.
pub fn is_in_pieces(dir: &Path) -> bool {
    let is_on = IS_ON || std::env::var(FOR_A_TEST).is_ok_and(|asked| asked == "1");
    is_on && has_pieces(dir)
}

fn has_pieces(dir: &Path) -> bool {
    dir.join(INDEX_FILE).is_file() && dir.join(FROM_FILE).is_file()
}

/// What the image in `dir` says of its disk in pieces.
pub fn published(dir: &Path) -> Option<Published> {
    let text = fs::read(dir.join("image.json")).ok()?;
    Published::read(&serde_json::from_slice(&text).ok()?)
}

pub(super) fn index(dir: &Path, published: &Published) -> io::Result<Index> {
    Index::read(&mut fs::File::open(dir.join(INDEX_FILE))?, published)
}

/// What the pieces of the disk of the image in `dir` are made of, whose index is `index`.
pub(super) fn disk_of(dir: &Path, index: Index, remotes: &Remotes) -> io::Result<Disk> {
    let from: From = serde_json::from_slice(&fs::read(dir.join(FROM_FILE))?)
        .map_err(|why| io::Error::other(format!("{FROM_FILE} is broken: {why}")))?;
    Ok(Disk::new(index, Beside::of(dir, remotes(&from))))
}

fn failed(what: impl std::fmt::Display) -> impl FnOnce(io::Error) -> Failure {
    move |why| Failure::Failed(format!("{what}: {why}"))
}

/// The pieces that the host reads of the disk at `path` itself, whose first piece is there.
pub(super) fn hosts_own(path: &Path, bytes: u64) -> io::Result<BTreeSet<u64>> {
    let partitions = crate::gpt::partitions(&mut fs::File::open(path)?)?;
    let found = partitions.iter().find(|partition| partition.name == SUPER);
    let found = found.ok_or_else(|| io::Error::other("the disk has no super partition"))?;
    let end = found.start.saturating_add(found.len).min(bytes);
    let before = 0..found.start.min(bytes).div_ceil(PIECE);
    Ok(before.chain(end / PIECE..count(bytes)).collect())
}

impl Store {
    fn pieces_folder(&self, version: &str) -> PathBuf {
        self.folder().join(FOLDER).join(version)
    }

    /// Whether the disk of the image `version` in `dir` is there with all that a start needs before it.
    pub fn has_come(&self, version: &str, dir: &Path) -> bool {
        let there = || {
            let published = published(dir)?;
            let index = index(dir, &published).ok()?;
            let path = self.pieces_folder(version).join(DISK_FILE);
            let (here, _) = Pieces::look(&path, published.bytes).ok()?;
            let first = index.first();
            let own = hosts_own(&path, published.bytes).ok()?;
            let is_there = |piece: &u64| here.has(*piece) || index.bundle_of(*piece).is_none();
            Some(first.iter().chain(&own).all(is_there))
        };
        there().unwrap_or(false)
    }

    /// Whether Android was up once from the disk of the image `version`, for which all came that a start may need.
    pub(super) fn was_up(&self, version: &str) -> bool {
        let nobody: Remotes = Arc::new(|_| Arc::new(Vec::new()));
        self.apps(version, Path::new(""), &nobody, Box::new(|| {}))
            .was_up()
    }

    /// How much is to be downloaded for what is missing of the pieces that the first of the image `version` in `dir`
    /// needs, and for that with what some start may need besides.
    pub(super) fn to_get(&self, version: &str, dir: &Path, remotes: &Remotes) -> (u64, u64) {
        let both = || {
            let published = published(dir)?;
            let index = index(dir, &published).ok()?;
            let path = self.pieces_folder(version).join(DISK_FILE);
            let here = Pieces::look(&path, published.bytes).ok();
            let is_absent = |piece: &u64| !here.as_ref().is_some_and(|(here, _)| here.has(*piece));
            let (first, needed) = (index.first(), index.needed());
            let known = Known::new(disk_of(dir, index, remotes).ok()?, self.others(version));
            let get = |these: Vec<u64>| {
                let absent = known.unknown(these.into_iter().filter(is_absent));
                known.disk().index().to_get(absent, beside_length(dir))
            };
            Some((get(first), get(needed)))
        };
        both().unwrap_or_default()
    }

    /// The same for the pieces `left` of the image `version` in `dir`, whose disk a start has.
    pub(super) fn to_get_of(&self, version: &str, dir: &Path, left: &BTreeSet<u64>) -> u64 {
        let known = self.used(version);
        known.map_or(0, |(_, known)| {
            let absent = known.unknown(left.iter().copied());
            known.disk().index().to_get(absent, beside_length(dir))
        })
    }

    /// Whether the disk has room for `bytes` more. One that does not say has.
    pub(super) fn has_room(&self, bytes: u64) -> bool {
        (self.free)(self.folder()).is_ok_and(|free| free >= bytes)
    }

    /// How many bytes are missing of what the image `version` in `dir` says that a start may need. None are where it
    /// says nothing.
    pub(super) fn needed_left(&self, version: &str, dir: &Path) -> u64 {
        let left = || {
            let published = published(dir)?;
            let index = index(dir, &published).ok()?;
            let path = self.pieces_folder(version).join(DISK_FILE);
            let here = Pieces::look(&path, published.bytes).ok();
            let is_here = |piece: &u64| here.as_ref().is_some_and(|(here, _)| here.has(*piece));
            let needed = index.needed().into_iter();
            Some(needed.filter(|piece| !is_here(piece)).count() as u64 * PIECE)
        };
        left().unwrap_or(0)
    }

    /// The pieces that are still to come of the image `version` in `dir` before Android starts without a connection
    /// whatever that start reads: all that are missing where nobody says what a start may need.
    pub fn missing(&self, version: &str, dir: &Path) -> Option<BTreeSet<u64>> {
        let published = published(dir)?;
        let index = index(dir, &published).ok()?;
        let path = self.pieces_folder(version).join(DISK_FILE);
        let here = Pieces::look(&path, published.bytes).ok();
        let is_missing = |piece: &u64| {
            let is_here = here.as_ref().is_some_and(|(here, _)| here.has(*piece));
            !is_here && index.bundle_of(*piece).is_some()
        };
        let needed = index.needed();
        Some(match needed.is_empty() {
            true => (0..count(published.bytes)).filter(is_missing).collect(),
            false => needed.into_iter().filter(is_missing).collect(),
        })
    }

    /// The disk of the image `version` in `dir` for a start: made when it is not there yet, or gone on
    /// with, with all that a start is known to read. `remotes` reads what the image says where it is, and
    /// `reconnects` says when the computer has a connection again. An image whose index or list is not
    /// what its `image.json` says is a [`Failure::Mismatch`].
    pub fn come(
        &self,
        version: &str,
        dir: &Path,
        remotes: &Remotes,
        reconnects: Reconnects,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<Coming, Failure> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        let (coming, known) = self.come_now(version, dir, remotes, reconnects, progress, stop)?;
        let used = (Arc::downgrade(&coming.by), Arc::downgrade(&known));
        self.lock_used().insert(version.to_owned(), used);
        Ok(coming)
    }

    /// The same before a start needs it, and with `all` also what some other start may need. One that has the disk
    /// already goes on having it alone.
    pub fn come_ahead(
        &self,
        version: &str,
        dir: &Path,
        remotes: &Remotes,
        all: bool,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        let has_all = || !all || self.needed_left(version, dir) == 0;
        if self.used(version).is_some() || (self.has_come(version, dir) && has_all()) {
            return Ok(());
        }
        // Nobody waits for a piece of it yet.
        let nobody: Reconnects = Box::new(|_| Ok(Box::new(())));
        let (coming, known) = self.come_now(version, dir, remotes, nobody, progress, stop)?;
        if all {
            let pieces = coming.by.pieces();
            self.bring_first(pieces, &known, &coming.needed, progress, stop)?;
            // And the apps, of which the user has all or used some. Android starts without them.
            let apps = self.apps(version, dir, remotes, Box::new(|| {}));
            self.bring_first(pieces, &known, &apps.comes(pieces), progress, stop)?;
            pieces
                .keep(&coming.needed, true)
                .and_then(|()| pieces.sync())
                .map_err(failed(format!("writing {}", coming.ready.path.display())))?;
        }
        Ok(())
    }

    fn lock_used(&self) -> MutexGuard<'_, UsedDisks> {
        self.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn used(&self, version: &str) -> Option<(Arc<Bringing>, Arc<Known>)> {
        let used = self.lock_used();
        let (by, known) = used.get(version)?;
        Some((by.upgrade()?, known.upgrade()?))
    }

    /// The apps of the image `version` in `dir`, whose disk comes in pieces. `tell` is called as something of them is
    /// another.
    pub(super) fn apps(
        &self,
        version: &str,
        dir: &Path,
        remotes: &Remotes,
        tell: Box<dyn Fn() + Send + Sync>,
    ) -> Apps {
        let disk = self.pieces_folder(version).join(DISK_FILE);
        Apps::new(version, dir, disk, self.folder(), remotes, tell)
    }

    /// The apps of the image whose apps were used last, but for `version`'s: what Android ran from before that.
    fn before(&self, version: &str, remotes: &Remotes) -> Option<Apps> {
        let folders = fs::read_dir(self.folder().join(FOLDER)).ok()?.flatten();
        let others = folders.filter_map(|folder| {
            let name = folder.file_name();
            let other = name.to_str().filter(|other| *other != version)?;
            let note = fs::read_to_string(folder.path().join(IMAGE_NOTE)).ok()?;
            let image = same_place(&folder.path(), Path::new(&note));
            // One that Android was never up from has nothing of the user's.
            let apps = self.apps(other, &image, remotes, Box::new(|| {}));
            let when = apps.settled().filter(|_| apps.was_up())?;
            Some((when, apps))
        });
        let last = others.max_by_key(|(when, _)| *when);
        last.map(|(_, apps)| apps)
    }

    /// Each image whose disk comes in pieces, and its apps.
    pub(super) fn images(&self, remotes: &Remotes) -> Vec<(String, Apps)> {
        let folders = fs::read_dir(self.folder().join(FOLDER));
        let folders = folders.into_iter().flatten().flatten();
        let image = |folder: fs::DirEntry| {
            let version = folder.file_name().into_string().ok()?;
            let folder = folder.path();
            let note = fs::read_to_string(folder.join(IMAGE_NOTE)).ok()?;
            let image = same_place(&folder, Path::new(&note));
            let apps = self.apps(&version, &image, remotes, Box::new(|| {}));
            Some((version, apps))
        };
        folders.filter_map(image).collect()
    }

    /// Does `what` with the disk of the image `version` while nobody else has it. Nothing when Android has it.
    pub(super) fn while_unused(
        &self,
        version: &str,
        what: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let _run = RUNS.lock().unwrap_or_else(|held| held.into_inner());
        match self.used(version) {
            Some(_) => Ok(()),
            None => what(),
        }
    }

    /// Makes `bytes` of room with the apps that nobody uses now of the disks that no start has: an image that Android
    /// may go back to keeps what it starts with. How many bytes that made. None are made while something else is
    /// done with the disks.
    pub(super) fn make_room(&self, remotes: &Remotes, bytes: u64) -> u64 {
        let _run = match RUNS.try_lock() {
            Ok(run) => run,
            Err(TryLockError::Poisoned(run)) => run.into_inner(),
            Err(TryLockError::WouldBlock) => return 0,
        };
        let mut made = 0;
        for (version, apps) in self.images(remotes) {
            if made >= bytes {
                break;
            }
            if self.used(&version).is_some() {
                continue;
            }
            let disk = self.pieces_folder(&version).join(DISK_FILE);
            let here = || {
                let length = fs::metadata(&disk)?.len();
                Ok::<_, io::Error>(Pieces::look(&disk, length)?.0.count())
            };
            let room = || -> io::Result<u64> {
                let Some(store) = feature_store::Store::own(&apps)? else {
                    return Ok(0);
                };
                let before = here()?;
                store.make_room(bytes - made)?;
                Ok(before.saturating_sub(here()?) * PIECE)
            };
            match room() {
                Ok(some) => made += some,
                Err(why) => eprintln!("no room is made of Android {version}: {why}"),
            }
        }
        made
    }

    /// The disks of the other images than `version`.
    fn others(&self, version: &str) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.folder().join(FOLDER)) else {
            return Vec::new();
        };
        let entries = entries.flatten().filter(|one| one.file_name() != *version);
        entries.map(|one| one.path().join(DISK_FILE)).collect()
    }

    fn come_now(
        &self,
        version: &str,
        dir: &Path,
        remotes: &Remotes,
        reconnects: Reconnects,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<(Coming, Arc<Known>), Failure> {
        let published = published(dir).ok_or_else(|| {
            Failure::Failed("its image.json says nothing of a disk in pieces".into())
        })?;
        let index = index(dir, &published).map_err(|why| match why.kind() {
            io::ErrorKind::InvalidData => Failure::Mismatch(why.to_string()),
            _ => failed(dir.join(INDEX_FILE).display())(why),
        })?;
        let folder = self.pieces_folder(version);
        let path = folder.join(DISK_FILE);
        let known = index.sums().sum();
        let pieces = match Pieces::open(&path, &known) {
            Ok(pieces) => pieces,
            // Of another image by the same name, or one that was cut off as it was made.
            Err(_) => {
                match fs::remove_dir_all(&folder) {
                    Err(why) if why.kind() != io::ErrorKind::NotFound => {
                        return Err(failed(format!("emptying {}", folder.display()))(why))
                    }
                    _ => {}
                }
                fs::create_dir_all(&folder)
                    .map_err(failed(format!("creating {}", folder.display())))?;
                let note = from_folder(&folder, dir);
                fs::write(folder.join(IMAGE_NOTE), note.to_string_lossy().as_bytes())
                    .map_err(failed(format!("writing {}", folder.display())))?;
                Pieces::make(&path, index.sums().clone())
                    .map_err(failed(format!("making {}", path.display())))?
            }
        };
        let (first, needed) = (index.first(), index.needed());
        let ready = Ready {
            path: path.clone(),
            disk_bytes: published.bytes,
            super_bytes: published.super_bytes,
        };
        let disk = disk_of(dir, index, remotes).map_err(failed(dir.join(FROM_FILE).display()))?;
        let disk = Known::new(disk, self.others(version));
        // The first piece says where the partitions are.
        self.bring_first(&pieces, &disk, &[0], &mut |_| {}, stop)?;
        let own = hosts_own(&path, published.bytes)
            .map_err(|why| Failure::Mismatch(format!("its partitions cannot be read: {why}")))?;
        let mut seen = BTreeSet::new();
        let wanted: Vec<u64> = first
            .into_iter()
            .chain(own)
            // One of zeros reads so where nothing was written.
            .filter(|piece| disk.disk().index().bundle_of(*piece).is_some() && seen.insert(*piece))
            .collect();
        // Without a connection those come at least that another image has.
        let known_first = disk.known_first(&wanted);
        self.bring_first(&pieces, &disk, &known_first, progress, stop)?;
        pieces
            .keep(&wanted, true)
            .and_then(|()| pieces.sync())
            .map_err(failed(format!("writing {}", path.display())))?;
        // Until Android was up from it. The image before may have been used meanwhile.
        if !self.was_up(version) {
            let apps = self.apps(version, dir, remotes, Box::new(|| {}));
            if let Err(why) = apps.settle(self.before(version, remotes).as_ref(), &pieces) {
                eprintln!("what the user has of the apps of Android {version} is not known: {why}");
            }
        }
        let known = Arc::new(disk);
        let from = Arc::clone(&known);
        let by = Bringing::with_connection(Arc::new(pieces), from, reconnects);
        let coming = Coming {
            ready,
            published,
            by,
            needed,
        };
        Ok((coming, known))
    }

    /// Has `wanted` there, or says why not all are.
    fn bring_first(
        &self,
        pieces: &Pieces,
        disk: &Known,
        wanted: &[u64],
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let missing: Vec<u64> = wanted
            .iter()
            .copied()
            .filter(|piece| !pieces.has(*piece))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let needed = missing.len() as u64 * PIECE;
        let no_room = |free: u64| {
            Failure::NoRoom(MissingRoom {
                bytes: needed.saturating_sub(free),
                folder: self.folder().to_owned(),
            })
        };
        // A disk that does not say what it has free says so when it is written to.
        if let Ok(free) = (self.free)(self.folder()) {
            if free < needed {
                return Err(no_room(free));
            }
        }
        let (mut done, mut why_not) = (0, None);
        pieces.bring_while(&missing, disk, &|| !stop(), &mut |_, came| match came {
            Ok(()) => {
                done += PIECE;
                progress(&Progress {
                    phase: "getting what a start reads of",
                    done,
                    total: needed,
                });
            }
            Err(why) => {
                why_not.get_or_insert_with(|| io::Error::new(why.kind(), why.to_string()));
            }
        });
        let Some(why) = why_not else {
            return Ok(());
        };
        Err(match why.kind() {
            io::ErrorKind::Interrupted if stop() => Failure::Stopped,
            io::ErrorKind::StorageFull => no_room((self.free)(self.folder()).unwrap_or(0)),
            io::ErrorKind::InvalidData => Failure::Mismatch(format!(
                "what its server has is not what its image.json says: {why}"
            )),
            io::ErrorKind::NetworkUnreachable => Failure::Away(why.to_string()),
            _ => Failure::Failed(format!(
                "{} of the {} MiB that a start needs are here, and the rest did not come: {why}",
                done >> 20,
                needed.div_ceil(1 << 20)
            )),
        })
    }

    /// Moves what the disk at `path`, whose image is gone, has of the disk of the image `version` in `dir` into that.
    fn take_over(&self, path: &Path, version: &str, dir: &Path) -> io::Result<()> {
        if let Some((by, known)) = self.used(version) {
            return known.take_over(path, by.pieces());
        }
        let own = self.pieces_folder(version).join(DISK_FILE);
        let published = published(dir).filter(|_| own.is_file());
        let Some(published) = published else {
            return Ok(());
        };
        let index = index(dir, &published)?;
        let pieces = Pieces::open(&own, &index.sums().sum())?;
        // Nobody is asked for any: what is wrong there stays away.
        let nowhere: Vec<u8> = Vec::new();
        let known = Known::new(Disk::new(index, Arc::new(nowhere)), [path.to_owned()]);
        known.take_over(path, &pieces)
    }

    /// Removes the disks that come of images which are no longer on this computer. What the disk of `current`, a
    /// version and its image's folder, can use of one is moved there first. One that is in use, or that could not be
    /// moved, stays until the next look here.
    pub fn remove_gone_pieces(&self, current: Option<(&str, &Path)>) -> Vec<PathBuf> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(entries) = fs::read_dir(self.folder().join(FOLDER)) else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        for folder in entries.flatten().map(|entry| entry.path()) {
            let note = fs::read_to_string(folder.join(IMAGE_NOTE));
            // Without the note it was cut off as it was made.
            let image = note.ok().map(|note| same_place(&folder, Path::new(&note)));
            if image.is_some_and(|image| has_pieces(&image)) {
                continue;
            }
            let version = folder.file_name().and_then(|name| name.to_str());
            if version.is_some_and(|version| self.used(version).is_some()) {
                continue;
            }
            let path = folder.join(DISK_FILE);
            if let Some((version, dir)) = current.filter(|(_, dir)| has_pieces(dir)) {
                match self.take_over(&path, version, dir) {
                    // The disk is full: these come again when somebody reads them.
                    Err(why) if why.kind() == io::ErrorKind::StorageFull => {}
                    Err(why) if path.is_file() => {
                        eprintln!("what {} has stays there: {why}", path.display());
                        continue;
                    }
                    _ => {}
                }
            }
            for (_, known) in self.lock_used().values() {
                if let Some(known) = known.upgrade() {
                    known.forget(&path);
                }
            }
            if fs::remove_dir_all(&folder).is_ok() {
                removed.push(folder);
            }
        }
        removed
    }
}
