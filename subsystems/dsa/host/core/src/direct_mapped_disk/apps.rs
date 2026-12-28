//! The apps of an image whose system disk comes in pieces, for who looks after them ([`dsx_files::feature_store`]):
//! each comes as it is used, and goes when the host's disk is full or nobody uses it.
//!
//! What a start of Android needs is no app's and stays, whatever the list of the apps says: the pieces that the index
//! names, those that the host reads itself, and those that a start on this computer read ([`Apps::keep_started`]).
//! Two starts do not read the same, so the last ones are not all among the first. So Android starts without a
//! connection also after room was made.
//!
//! The default apps are the user's from the start, as if they had chosen them: all of each comes, and stays until the
//! user removes it. What they chose or used of an image, and when, holds for the image after it too, by the names of
//! the apps ([`Apps::settle`]).
//!
//! Nothing vouches for the list of the apps. A wrong one costs time alone: what goes is brought again, and is
//! compared with the signed list then.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use dsx_files::feature_book::{Book, Use, NAMED};
use dsx_files::feature_store::{Home, Own};
use dsx_files::features::{self, Feature, Features, Places};
use dsx_files::file_write::replace;
use dsx_files::folder::Bringing;
use dsx_files::pieces::{count, Here, Pieces};

use super::bundles::{Disk, Index, Published};
use super::coming::{disk_of, hosts_own, index, published, Remotes};
use super::files::FEATURES_FILE;
use super::upkeep::Upkeep;

/// The file with the user's choice of what goes by itself, in the folder of the disks: it is for every image.
const RULE_FILE: &str = "unused-features";
/// What is put after the disk's name for the days on which each app was used, and for what starts read.
const USES: &str = ".uses";
const STARTED: &str = ".started";
/// And for the pieces of the apps that are to come though nobody reads them.
const COMES: &str = ".comes";

/// The apps that Android comes with for the user, of which all is on this computer.
pub const DEFAULT_APPS: [&str; 7] = [
    "com.android.deskclock",
    "com.android.gallery3d",
    "com.android.camera2",
    "com.android.music",
    "com.android.calculator2",
    "com.android.soundrecorder",
    "com.android.documentsui",
];

/// The pieces that a file beside the disk names.
fn noted(path: &Path, count: u64) -> Here {
    let mut noted = Here::none(count);
    let said = std::fs::read(path).unwrap_or_default();
    for piece in 0..count {
        let byte = said.get((piece / 8) as usize);
        if byte.is_some_and(|byte| byte >> (piece % 8) & 1 != 0) {
            noted.set(piece, true);
        }
    }
    noted
}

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
    /// Asks the host for the day on which something goes, for who looks after them.
    upkeep: Option<Arc<Upkeep>>,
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
            upkeep: None,
        }
    }

    pub(super) fn with_upkeep(self, upkeep: &Arc<Upkeep>) -> Self {
        Self {
            upkeep: Some(Arc::clone(upkeep)),
            ..self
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
        noted(&self.beside(STARTED), pieces)
    }

    /// When each of `count` apps was used, and why the user has it.
    fn uses(&self, count: u32) -> io::Result<Vec<Use>> {
        let bytes = match std::fs::read(self.uses_path()) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => Vec::new(),
            bytes => bytes?,
        };
        Ok(Use::read(&bytes, count as usize))
    }

    /// When something of them was used or chosen last. None for those that nobody settled.
    pub(super) fn settled(&self) -> Option<SystemTime> {
        std::fs::metadata(self.uses_path()).ok()?.modified().ok()
    }

    /// Has these be as the user had those of `before`, the image that Android ran from until now, for a disk from
    /// which Android was not up yet. `pieces` are this one's. An app that the user chose comes whole. Of one that
    /// they used comes what was here of it, and all of it when some of that is another now: it is to run without a
    /// connection as it did. The default apps are chosen where nothing else is known of them.
    pub(super) fn settle(&self, before: Option<&Apps>, pieces: &Pieces) -> io::Result<()> {
        let Some(book) = self.book()? else {
            return Ok(());
        };
        let index = index(&self.dir, &self.published()?)?;
        let old = match before {
            Some(before) => before.for_the_next()?,
            None => None,
        };
        let mut uses = Vec::new();
        let (mut chosen, mut others) = (BTreeSet::new(), BTreeSet::new());
        let mut comes = BTreeSet::new();
        for number in 0..book.count() {
            let app = book.feature(number);
            let was = old
                .as_ref()
                .and_then(|old| Some((old, old.book.find(&app.name)?)));
            let mut its = Use::default();
            match was {
                Some((old, was)) => {
                    its = Use {
                        // What is shown of this disk is another kernel's to say.
                        trial: 0,
                        ..old.uses[was as usize]
                    };
                    if its.roots == 0 && its.last > 0 {
                        comes.extend(old.counterparts(was, app, &index));
                    }
                }
                None if DEFAULT_APPS.contains(&app.name.as_str()) => its.roots = NAMED,
                None => {}
            }
            match its.roots {
                0 => others.insert(number),
                _ => chosen.insert(number),
            };
            uses.extend(its.bytes());
        }
        let chosen: Vec<u32> = chosen.into_iter().collect();
        let chosen = book.with_needs(&chosen);
        others.retain(|one| !chosen.contains(one));
        let kept = book.all_pieces(&chosen);
        pieces.keep(&book.all_pieces(&others), false)?;
        pieces.keep(&kept, true)?;
        comes.extend(kept);
        let mut note = Here::none(pieces.count());
        for piece in comes {
            // One of zeros is there as it is.
            note.set(piece, index.bundle_of(piece).is_some());
        }
        replace(&self.beside(COMES), note.bytes(), "comes-new")?;
        replace(&self.uses_path(), &uses, "uses-new")
    }

    fn for_the_next(&self) -> io::Result<Option<Old>> {
        let Some(book) = self.book()? else {
            return Ok(None);
        };
        let published = self.published()?;
        Ok(Some(Old {
            uses: self.uses(book.count())?,
            here: Pieces::look(&self.path, published.bytes)?.0,
            index: index(&self.dir, &published)?,
            book,
        }))
    }

    /// How much is to be downloaded before the app `package` can begin, of which nothing is here. None for one that has
    /// some of it, and for one that is no app of this image.
    pub(super) fn absent(&self, package: &str) -> io::Result<Option<u64>> {
        let Some(book) = self.book()? else {
            return Ok(None);
        };
        let Some(app) = book
            .find_app(package)
            .filter(|_| book.absent(package).is_some())
        else {
            return Ok(None);
        };
        let index = index(&self.dir, &self.published()?)?;
        let its = book.all_pieces(&book.with_needs(&[app]));
        Ok(Some(index.to_get(its, 0)))
    }

    /// The pieces of the apps that are still to come though nobody reads them.
    pub(super) fn comes(&self, pieces: &Pieces) -> Vec<u64> {
        let path = self.beside(COMES);
        if !path.exists() {
            return Vec::new();
        }
        let (noted, here, kept) = (noted(&path, pieces.count()), pieces.here(), pieces.kept());
        let absent = (0..pieces.count()).filter(|piece| noted.has(*piece) && !here.has(*piece));
        // One that the user removed since, or that went, does not come back for this: nothing is known of its use.
        let list = self.list(pieces.count());
        let uses = list
            .as_ref()
            .ok()
            .and_then(|list| self.uses(list.count()).ok());
        let is_used = |piece: u64| {
            let app = list.as_ref().ok()?.find(piece).ok()??;
            Some(uses.as_ref()?.get(app as usize)?.last > 0)
        };
        let left: Vec<u64> = absent
            .filter(|piece| kept.has(*piece) || is_used(*piece) == Some(true))
            .collect();
        if left.is_empty() {
            // From now on they come and go as the user has them do.
            let _ = std::fs::remove_file(&path);
        }
        left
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

/// The apps of the image before.
struct Old {
    book: Book,
    uses: Vec<Use>,
    here: Here,
    index: Index,
}

impl Old {
    /// The pieces of `app`, of the disk of `index`, for what was here of the app `was`: the same ones, or all of them
    /// when some are not the same any more.
    fn counterparts(&self, was: u32, app: &Feature, index: &Index) -> Vec<u64> {
        let mut now: HashMap<&[u8], u64> = HashMap::new();
        for piece in app.pieces.clone() {
            now.extend(index.sum_of(piece).map(|sum| (sum, piece)));
        }
        let its = self.book.feature(was).pieces.clone();
        let were = its.filter(|piece| self.here.has(*piece));
        let same = were.map(|piece| now.get(self.index.sum_of(piece)?).copied());
        let same: Option<Vec<u64>> = same.collect();
        same.unwrap_or_else(|| app.pieces.clone().collect())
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
        let uses = self.uses(list.count())?;
        let uses: Vec<u8> = uses.into_iter().flat_map(Use::bytes).collect();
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

    fn follow(&self) {
        if let Some(upkeep) = &self.upkeep {
            upkeep.follow();
        }
    }
}
