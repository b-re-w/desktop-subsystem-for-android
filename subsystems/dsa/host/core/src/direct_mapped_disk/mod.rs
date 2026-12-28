//! The system disk a start mounts from, made on the host from the image's.
//!
//! The published image compresses its read-only partitions (erofs with LZ4), which keeps its
//! download under GitHub's 2 GiB limit for one file, and a compressed file cannot be mapped
//! with DAX. So the host makes the disk the kernel maps itself, from the image's verified
//! `system.vhdx`: the same disk with every erofs partition copied uncompressed
//! ([`erofs_write`]) and the super partition laid out again around them ([`disk`]), as a file
//! of the disk's bytes alone.
//!
//! The copy is made the same way everywhere, so the image build makes it once too and
//! records its SHA-256 in `image.json` (`direct_mapped.system_disk`), which the signed release
//! list covers with its own hash. The host checks what it made against that hash before it
//! uses it: the copy is checked, not trusted. A change to how the copy is made changes the
//! bytes, so it comes with a new [`FORMAT`], and an image made for another format is booted
//! as before.
//!
//! [`Store`] keeps the copies in a folder of the host's: making one in the background,
//! resuming where an interrupted run stopped, checking it, and removing the copy of an image
//! that is no longer the current one. Where Android runs from the copy alone, the copy is the
//! image's one system disk ([`Store::keep_only`]): the compressed one goes, and the copy stays for
//! as long as the image does.

mod apps;
pub mod bundles;
pub mod coming;
pub mod disk;
pub mod files;
pub mod getting;
mod known;
pub use crate::{erofs_read, lz4};
pub mod erofs_write;
mod only;
mod pieces;
pub mod reserve;
pub mod upkeep;
pub mod worker;

pub use only::{is_elsewhere, PLACE_FILE};
pub use worker::DirectMappedImages;

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use crate::vhdx::ReadAt;

/// How the copy is made. The image build records the format it made its hash with, and a
/// host makes only copies of its own format.
pub const FORMAT: u32 = 1;

/// What `image.json` says of the copy (`direct_mapped.system_disk`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemDisk {
    /// The [`FORMAT`] the build made it in.
    pub format: u32,
    /// The disk's size: a whole number of 2 MiB.
    pub bytes: u64,
    /// The SHA-256 of the disk's bytes, in hexadecimal.
    pub sha256: String,
    /// The size of its super partition, which the kernel command line's partition list
    /// gives for it.
    pub super_bytes: u64,
    /// The SHA-256 of the SHA-256s of the disk's pieces of 4 MiB, one after the other, in
    /// hexadecimal: it says as much of every byte as `sha256`, and the pieces are read and
    /// hashed beside each other. `None` for an image from before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pieces_sha256: Option<String>,
}

impl SystemDisk {
    /// Whether this host can make the copy: its format, and a plausible description.
    pub fn is_usable(&self) -> bool {
        let is_hash = |text: &str| text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit());
        self.format == FORMAT
            && self.bytes > 0
            && self.bytes % disk::DISK_ALIGNMENT == 0
            && self.super_bytes > 0
            && self.super_bytes < self.bytes
            && is_hash(&self.sha256)
            && self.pieces_sha256.as_deref().is_none_or(is_hash)
    }

    /// The hash a disk is checked with, which [`SystemDisk::hash_of`] makes of it: the one of its
    /// pieces when the image names it.
    pub fn hash(&self) -> &str {
        self.pieces_sha256.as_deref().unwrap_or(&self.sha256)
    }

    /// The [`hash`](Self::hash) of the disk in the file at `path`, of all its bytes. `progress` is
    /// told how far it is, and `stop` asked whether to end.
    pub fn hash_of(
        &self,
        path: &Path,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<String, Failure> {
        if self.pieces_sha256.is_some() {
            pieces::hash_file(path, self.bytes, progress, stop)
        } else {
            hash_file(path, self.bytes, progress, stop)
        }
    }
}

/// Describes the copy of the system disk `source` with its partitions in `keep` left as they
/// are: what the image build records in `image.json`. Nothing is written; the copy's bytes go
/// through the hash only.
pub fn describe(source: &mut dyn ReadAt, keep: &[String]) -> Result<SystemDisk, String> {
    let plan = disk::plan(source, keep)?;
    let mut hash = HashingSink(Sha256::new(), pieces::Pieces::default());
    for index in 0..plan.units().len() {
        plan.write_unit(source, index, &mut hash, &|| false)?;
    }
    Ok(SystemDisk {
        format: FORMAT,
        bytes: plan.disk_bytes,
        sha256: hex(&hash.0.finalize()),
        super_bytes: plan.super_bytes,
        pieces_sha256: Some(hash.1.finish()),
    })
}

struct HashingSink(Sha256, pieces::Pieces);

impl Write for HashingSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        self.1.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The size of the file at `path` and the SHA-256 of all of it, in hexadecimal.
pub fn file_sha256(path: &Path) -> io::Result<(u64, String)> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut len = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        len += n as u64;
    }
    Ok((len, hex(&hash.finalize())))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A copy that is ready to boot from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    /// The file of the disk's bytes.
    pub path: PathBuf,
    pub disk_bytes: u64,
    pub super_bytes: u64,
}

/// How far a run is, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// What it is doing: "making" or "checking".
    pub phase: &'static str,
    pub done: u64,
    pub total: u64,
}

/// What the store records of a checked copy, beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    disk: SystemDisk,
    /// The file as it was when it was checked: a copy changed since is not used.
    file_bytes: u64,
    modified_ns: u128,
    /// The folder of the image whose one system disk this is ([`Store::keep_only`]), from the
    /// store's folder on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    only_of: Option<PathBuf>,
}

/// What a run in progress records, so the next one resumes after the last whole stretch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Resume {
    disk: SystemDisk,
    /// How many of the copy's stretches ([`disk::DiskPlan::units`]) are done, from its start on.
    stretches_done: usize,
}

/// How a run writes the copy.
#[derive(Clone, Copy)]
enum Pace<'a> {
    /// One stretch after the other, so the rest of the computer goes first. It ends as one that was
    /// asked to stop does once the function says that a boot waits for the copy, which then goes on
    /// where it was.
    Behind(&'a dyn Fn() -> bool),
    /// Several stretches beside each other: a boot waits for it.
    Awaited,
}

/// Only one run at a time touches a store's folder in this process, whoever starts it.
static RUNS: Mutex<()> = Mutex::new(());

/// The folder that keeps the copies, one per image version: `<version>.img` and its record
/// `<version>.img.json` once checked, `<version>.part.img` and `<version>.part.json` while
/// it is being made.
#[derive(Clone)]
pub struct Store {
    folder: PathBuf,
    /// The bytes free for this program on the disk that holds a folder.
    free: FreeBytes,
    /// The disks that come in pieces and that a start of Android has now, by their versions. Nobody else opens one
    /// meanwhile.
    used: coming::Used,
}

/// Says how many bytes are free for this program on the disk that holds the folder it is given.
type FreeBytes = Arc<dyn Fn(&Path) -> io::Result<u64> + Send + Sync>;

fn modified_ns(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// Writes `value` to `path`, whole or not at all. Its name may come to the disk later: this runs
/// after each stretch of a copy, which is only made again from the stretch before.
fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let temporary = path.with_extension("json.new");
    let text = serde_json::to_vec_pretty(value).expect("serialises");
    let mut file = fs::File::create(&temporary)
        .map_err(|e| format!("writing {}: {e}", temporary.display()))?;
    file.write_all(&text)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("writing {}: {e}", temporary.display()))?;
    drop(file);
    fs::rename(&temporary, path).map_err(|e| format!("placing {}: {e}", path.display()))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Why a run failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// It was asked to stop; the next run resumes.
    Stopped,
    /// What it made does not have the hash the image names; it was removed.
    Mismatch(String),
    /// The disk has too little room for it. What was written of it was removed, so that it keeps
    /// no room either.
    NoRoom(MissingRoom),
    /// Nobody can be asked for what is missing of it now: the computer has no connection, or the server is away.
    Away(String),
    /// The copy cannot be made: the image, the disk, or this host's format.
    Failed(String),
}

/// How much more room a copy needs, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingRoom {
    pub bytes: u64,
    pub folder: PathBuf,
}

/// "812 MiB more room in <folder>".
impl std::fmt::Display for MissingRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mebibytes = self.bytes.div_ceil(1 << 20).max(1);
        write!(f, "{mebibytes} MiB more room in {}", self.folder.display())
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Stopped => write!(f, "stopped before it was done"),
            Failure::NoRoom(room) => write!(f, "it needs {room}"),
            Failure::Mismatch(why) | Failure::Away(why) | Failure::Failed(why) => {
                write!(f, "{why}")
            }
        }
    }
}

impl Store {
    /// The store in `folder`.
    pub fn new(folder: impl Into<PathBuf>) -> Store {
        Store {
            folder: folder.into(),
            free: Arc::new(|folder| Ok(dsx_files::folder::disk_space(folder)?.1)),
            used: coming::Used::default(),
        }
    }

    /// The store on a disk whose free room `free` says, for tests.
    #[cfg(test)]
    fn with_free_room(
        mut self,
        free: impl Fn(&Path) -> io::Result<u64> + Send + Sync + 'static,
    ) -> Store {
        self.free = Arc::new(free);
        self
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The copy of the image `version`.
    pub fn path(&self, version: &str) -> PathBuf {
        self.folder.join(format!("{version}.img"))
    }

    fn record_path(&self, version: &str) -> PathBuf {
        self.folder.join(format!("{version}.img.json"))
    }

    fn part_path(&self, version: &str) -> PathBuf {
        self.folder.join(format!("{version}.part.img"))
    }

    fn resume_path(&self, version: &str) -> PathBuf {
        self.folder.join(format!("{version}.part.json"))
    }

    /// The copy of `version` when it was checked against `expected` and has not changed
    /// since: what a boot uses, and nothing else.
    pub fn ready(&self, version: &str, expected: &SystemDisk) -> Option<Ready> {
        let record: Record = read_json(&self.record_path(version))?;
        let meta = fs::metadata(self.path(version)).ok()?;
        (record.disk == *expected
            && meta.len() == expected.bytes
            && record.file_bytes == meta.len()
            && record.modified_ns == modified_ns(&meta))
        .then(|| Ready {
            path: self.path(version),
            disk_bytes: expected.bytes,
            super_bytes: expected.super_bytes,
        })
    }

    /// Removes every copy, finished or not, of an image other than those `kept`: an image that
    /// was replaced takes its copy with it. One that is the only system disk of an image still on
    /// this computer stays ([`Store::keep_only`]).
    pub fn remove_others(&self, kept: &[&str]) -> Vec<PathBuf> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(entries) = fs::read_dir(&self.folder) else {
            return Vec::new();
        };
        let mine: Vec<_> = kept
            .iter()
            .flat_map(|version| {
                [
                    self.path(version),
                    self.record_path(version),
                    self.part_path(version),
                    self.resume_path(version),
                ]
            })
            .map(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        let mut removed = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let beside = self.folder.join(format!("{name}.json"));
            if self.is_an_images_only(&entry.path()) || self.is_an_images_only(&beside) {
                continue;
            }
            if !mine.contains(&Some(name)) && fs::remove_file(entry.path()).is_ok() {
                removed.push(entry.path());
            }
        }
        removed
    }

    fn remove(&self, version: &str) {
        for path in [
            self.path(version),
            self.record_path(version),
            self.part_path(version),
            self.resume_path(version),
        ] {
            let _ = fs::remove_file(path);
        }
    }

    /// Checks the copy of `version` byte by byte against `expected`, as the service does when
    /// it starts: a copy that differs is removed (and made again by the next
    /// [`produce`](Self::produce)), one that matches is recorded again as it is now. Returns
    /// whether a checked copy is there.
    pub fn verify(
        &self,
        version: &str,
        expected: &SystemDisk,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<bool, Failure> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        self.verify_locked(version, expected, progress, stop)
    }

    /// As [`verify`](Self::verify), unless `checked` says, with the store held, that this run of
    /// the service checked the copy meanwhile: then it is not read again, and the answer is `None`.
    /// `mark` is called for a copy that matches before anyone else gets the store.
    pub fn verify_unless(
        &self,
        version: &str,
        expected: &SystemDisk,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
        checked: &dyn Fn() -> bool,
        mark: &dyn Fn(),
    ) -> Result<Option<bool>, Failure> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        if checked() && self.ready(version, expected).is_some() {
            return Ok(None);
        }
        let matches = self.verify_locked(version, expected, progress, stop)?;
        if matches {
            mark();
        }
        Ok(Some(matches))
    }

    fn verify_locked(
        &self,
        version: &str,
        expected: &SystemDisk,
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<bool, Failure> {
        let path = self.path(version);
        let Ok(meta) = fs::metadata(&path) else {
            let _ = fs::remove_file(self.record_path(version));
            return Ok(false);
        };
        let matches = meta.len() == expected.bytes
            && match expected.hash_of(&path, progress, stop) {
                Ok(actual) => actual.eq_ignore_ascii_case(expected.hash()),
                Err(Failure::Stopped) => return Err(Failure::Stopped),
                Err(_) => false,
            };
        if !matches {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(self.record_path(version));
            return Ok(false);
        }
        let meta = fs::metadata(&path)
            .map_err(|e| Failure::Failed(format!("reading {}: {e}", path.display())))?;
        let only_of =
            read_json::<Record>(&self.record_path(version)).and_then(|record| record.only_of);
        write_json(
            &self.record_path(version),
            &Record {
                disk: expected.clone(),
                file_bytes: meta.len(),
                modified_ns: modified_ns(&meta),
                only_of,
            },
        )
        .map_err(Failure::Failed)?;
        Ok(true)
    }

    /// Makes the copy of `version` from its system disk `source` (the image's `system.vhdx`,
    /// already checked against the signed list), leaving the partitions in `keep` as they
    /// are, unless a checked one is there; resumes a run that stopped. The copy is synced and
    /// then checked against `expected` before it takes its name; one that does not match is
    /// removed and made once more from the start. Copies of other images are left as they are.
    pub fn produce(
        &self,
        version: &str,
        source: &Path,
        expected: &SystemDisk,
        keep: &[String],
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<Ready, Failure> {
        let nobody_waits = || false;
        self.produce_then(
            version,
            source,
            expected,
            keep,
            progress,
            stop,
            &nobody_waits,
            &|| {},
        )
    }

    /// As [`produce`](Self::produce), with `mark` called once a checked copy is there, before
    /// anyone else gets the store: whoever waited for it then knows not to read the copy again.
    /// Once `awaited` says that a boot waits for a copy, the run stops, and that boot goes on with
    /// it ([`make_unless_there`](Self::make_unless_there)).
    #[allow(clippy::too_many_arguments)]
    pub fn produce_then(
        &self,
        version: &str,
        source: &Path,
        expected: &SystemDisk,
        keep: &[String],
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
        awaited: &dyn Fn() -> bool,
        mark: &dyn Fn(),
    ) -> Result<Ready, Failure> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        self.prepare(expected)?;
        if let Some(ready) = self.ready(version, expected) {
            mark();
            return Ok(ready);
        }
        let mut last = None;
        for _ in 0..2 {
            let pace = Pace::Behind(awaited);
            match self.attempt(version, source, expected, keep, progress, stop, pace) {
                Ok(ready) => {
                    mark();
                    return Ok(ready);
                }
                Err(Failure::Mismatch(why)) => {
                    self.remove(version);
                    last = Some(why);
                }
                Err(other) => return Err(other),
            }
        }
        Err(Failure::Mismatch(last.unwrap_or_default()))
    }

    /// Makes the copy of the image `version`, which is not the current one yet, as
    /// [`produce_then`](Self::produce_then) does, and leaves the copies of others alone: Android may
    /// run from one of them.
    #[allow(clippy::too_many_arguments)]
    pub fn make_ahead(
        &self,
        version: &str,
        source: &Path,
        expected: &SystemDisk,
        keep: &[String],
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
        awaited: &dyn Fn() -> bool,
    ) -> Result<Ready, Failure> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        self.prepare(expected)?;
        if self.path(version).exists() && self.verify_locked(version, expected, progress, stop)? {
            if let Some(ready) = self.ready(version, expected) {
                return Ok(ready);
            }
        }
        let pace = Pace::Behind(awaited);
        let made = self.attempt(version, source, expected, keep, progress, stop, pace);
        if let Err(Failure::Mismatch(_)) = made {
            self.remove(version);
        }
        made
    }

    /// Makes the copy of `version` for a boot that cannot start without it, unless it is
    /// there by the time the store is free: `checked` says, with the store held, whether this
    /// run of the service already checked it (another thread made it while the boot waited),
    /// and a copy found but not checked is checked against `expected` rather than made again.
    /// Otherwise it is made as [`Store::produce`] makes it, from where a run that stopped was, but
    /// with several stretches written beside each other. `mark` is called once a checked copy is
    /// there, before anyone else gets the store.
    #[allow(clippy::too_many_arguments)]
    pub fn make_unless_there(
        &self,
        version: &str,
        source: &Path,
        expected: &SystemDisk,
        keep: &[String],
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
        checked: &dyn Fn() -> bool,
        mark: &dyn Fn(),
    ) -> Result<(Ready, bool), Failure> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        self.prepare(expected)?;
        if checked() {
            if let Some(ready) = self.ready(version, expected) {
                return Ok((ready, false));
            }
        }
        if self.path(version).exists() && self.verify_locked(version, expected, progress, stop)? {
            if let Some(ready) = self.ready(version, expected) {
                mark();
                return Ok((ready, false));
            }
        }
        let mut last = None;
        for _ in 0..2 {
            let pace = Pace::Awaited;
            match self.attempt(version, source, expected, keep, progress, stop, pace) {
                Ok(ready) => {
                    mark();
                    return Ok((ready, true));
                }
                Err(Failure::Mismatch(why)) => {
                    self.remove(version);
                    last = Some(why);
                }
                Err(other) => return Err(other),
            }
        }
        Err(Failure::Mismatch(last.unwrap_or_default()))
    }

    /// Makes the copy of `version` again from its system disk `source`, from the start, once:
    /// the copy there, checked or not, and any unfinished run are removed first. For a copy
    /// that did not pass a boot's check although the image's own disk did: one cut short by a
    /// crash or a full disk, or changed since it was checked. A copy made so that does not
    /// match `expected` is removed, and the caller decides what the boot does.
    pub fn remake(
        &self,
        version: &str,
        source: &Path,
        expected: &SystemDisk,
        keep: &[String],
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<Ready, Failure> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        self.prepare(expected)?;
        self.remove(version);
        let made = self.attempt(
            version,
            source,
            expected,
            keep,
            progress,
            stop,
            Pace::Awaited,
        );
        if let Err(Failure::Mismatch(_)) = made {
            self.remove(version);
        }
        made
    }

    /// Checks that this host makes the copy `expected` describes, and that the store's folder
    /// is there.
    fn prepare(&self, expected: &SystemDisk) -> Result<(), Failure> {
        if !expected.is_usable() {
            return Err(Failure::Failed(format!(
                "the image describes its direct-mapped disk in format {}, and this host makes \
                 format {FORMAT}",
                expected.format
            )));
        }
        fs::create_dir_all(&self.folder)
            .map_err(|e| Failure::Failed(format!("creating {}: {e}", self.folder.display())))
    }

    /// Whether the disk has room for what is left of the copy of `version`, which is written to
    /// `file` and whose `units` are written up to `done`. When it has not, what is written goes: a
    /// copy that cannot be finished would only keep that room from everything else.
    fn need_room(
        &self,
        file: &fs::File,
        units: &[disk::Unit],
        done: usize,
        version: &str,
    ) -> Result<(), Failure> {
        let bytes = |units: &[disk::Unit]| units.iter().map(|unit| unit.len).sum::<u64>();
        // A disk that does not say what it has free says so when it is written to.
        let Ok(free) = (self.free)(&self.folder) else {
            return Ok(());
        };
        if free >= bytes(&units[done..]) {
            return Ok(());
        }
        // The room is free as soon as the file is empty, on a host that keeps an open file too.
        let _ = file.set_len(0);
        for path in [self.part_path(version), self.resume_path(version)] {
            let _ = fs::remove_file(path);
        }
        let free = (self.free)(&self.folder).unwrap_or(free);
        Err(Failure::NoRoom(MissingRoom {
            bytes: bytes(units).saturating_sub(free),
            folder: self.folder.clone(),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn attempt(
        &self,
        version: &str,
        source: &Path,
        expected: &SystemDisk,
        keep: &[String],
        progress: &mut dyn FnMut(&Progress),
        stop: &dyn Fn() -> bool,
        pace: Pace<'_>,
    ) -> Result<Ready, Failure> {
        let mut dev = crate::vhdx::open_disk(source)
            .map_err(|e| Failure::Failed(format!("opening {}: {e}", source.display())))?;
        let plan = disk::plan(dev.as_mut(), keep).map_err(Failure::Failed)?;
        if plan.disk_bytes != expected.bytes || plan.super_bytes != expected.super_bytes {
            return Err(Failure::Failed(format!(
                "the copy would be {} bytes with a super partition of {}, and the image says {} \
                 and {}; it was made another way",
                plan.disk_bytes, plan.super_bytes, expected.bytes, expected.super_bytes
            )));
        }
        let units = plan.units();
        let part = self.part_path(version);
        let resume_path = self.resume_path(version);
        let resumed: Option<Resume> = read_json(&resume_path);
        let mut done = match resumed {
            Some(r) if r.disk == *expected && part.exists() && r.stretches_done <= units.len() => {
                r.stretches_done
            }
            _ => {
                let _ = fs::remove_file(&part);
                0
            }
        };
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&part)
            .map_err(|e| Failure::Failed(format!("opening {}: {e}", part.display())))?;
        let total = plan.disk_bytes;
        // A boot's run that ended may have written stretches past the ones it recorded: they are
        // written again, so they hold no room that the copy still needs.
        let let_go_past = |file: &fs::File, done: usize| {
            if let Some(next) = units.get(done) {
                if file.metadata().is_ok_and(|meta| meta.len() > next.offset) {
                    let _ = file.set_len(next.offset);
                }
            }
        };
        let_go_past(&file, done);
        self.need_room(&file, &units, done, version)?;
        let record = |stretches_done: usize| {
            let disk = expected.clone();
            write_json(
                &resume_path,
                &Resume {
                    disk,
                    stretches_done,
                },
            )
            .map_err(Failure::Failed)
        };
        if let Pace::Awaited = pace {
            let written = pieces::write_beside(&plan, source, &part, done, progress, stop);
            if let Err((from_start, why)) = written {
                // Something else may have filled the disk meanwhile.
                if let Failure::Failed(_) = &why {
                    let_go_past(&file, from_start);
                    self.need_room(&file, &units, from_start, version)?;
                }
                // What is written up to there is on the disk before the record says so.
                if from_start > done && file.sync_data().is_ok() {
                    let _ = record(from_start);
                }
                return Err(why);
            }
            done = units.len();
        }
        let give_way = || match pace {
            Pace::Behind(awaited) => stop() || awaited(),
            Pace::Awaited => stop(),
        };
        while done < units.len() {
            if give_way() {
                return Err(Failure::Stopped);
            }
            let unit = &units[done];
            let written = (|| {
                file.seek(SeekFrom::Start(unit.offset))
                    .map_err(|e| Failure::Failed(format!("writing {}: {e}", part.display())))?;
                {
                    let mut out = io::BufWriter::with_capacity(4 << 20, &mut file);
                    let mut reporting = Reporting {
                        inner: &mut out,
                        at: unit.offset,
                        total,
                        progress: &mut *progress,
                        last: 0,
                    };
                    plan.write_unit(dev.as_mut(), done, &mut reporting, &give_way)
                        .map_err(why_not_written)?;
                    out.flush()
                        .map_err(|e| Failure::Failed(format!("writing {}: {e}", part.display())))?;
                }
                file.sync_data()
                    .map_err(|e| Failure::Failed(format!("writing {}: {e}", part.display())))?;
                record(done + 1)
            })();
            if let Err(why @ Failure::Failed(_)) = written {
                // Something else may have filled the disk meanwhile.
                self.need_room(&file, &units, done, version)?;
                return Err(why);
            }
            written?;
            done += 1;
        }
        file.set_len(plan.disk_bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| Failure::Failed(format!("writing {}: {e}", part.display())))?;
        drop(file);
        let actual = expected.hash_of(&part, progress, stop)?;
        if !actual.eq_ignore_ascii_case(expected.hash()) {
            return Err(Failure::Mismatch(format!(
                "the disk made from {} has SHA-256 {actual}; the image says {}",
                source.display(),
                expected.hash()
            )));
        }
        let path = self.path(version);
        let _ = fs::remove_file(&path);
        fs::rename(&part, &path)
            .map_err(|e| Failure::Failed(format!("placing {}: {e}", path.display())))?;
        let meta = fs::metadata(&path)
            .map_err(|e| Failure::Failed(format!("reading {}: {e}", path.display())))?;
        write_json(
            &self.record_path(version),
            &Record {
                disk: expected.clone(),
                file_bytes: meta.len(),
                modified_ns: modified_ns(&meta),
                only_of: None,
            },
        )
        .map_err(Failure::Failed)?;
        let _ = fs::remove_file(&resume_path);
        Ok(Ready {
            path,
            disk_bytes: plan.disk_bytes,
            super_bytes: plan.super_bytes,
        })
    }
}

/// What an error of writing a stretch of the copy says of the run.
fn why_not_written(why: String) -> Failure {
    if why == "stopped" || why.ends_with(": stopped") {
        Failure::Stopped
    } else {
        Failure::Failed(why)
    }
}

/// The SHA-256 of the disk bytes of the file at `path` (its first `bytes`), in hexadecimal.
fn hash_file(
    path: &Path,
    bytes: u64,
    progress: &mut dyn FnMut(&Progress),
    stop: &dyn Fn() -> bool,
) -> Result<String, Failure> {
    let mut file = fs::File::open(path)
        .map_err(|e| Failure::Failed(format!("opening {}: {e}", path.display())))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut done = 0u64;
    while done < bytes {
        if stop() {
            return Err(Failure::Stopped);
        }
        let take = (bytes - done).min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..take])
            .map_err(|e| Failure::Mismatch(format!("reading {}: {e}", path.display())))?;
        hash.update(&buf[..take]);
        done += take as u64;
        progress(&Progress {
            phase: "checking",
            done,
            total: bytes,
        });
    }
    Ok(hex(&hash.finalize()))
}

/// Passes writes on and tells `progress` where the copy is, every 64 MiB.
struct Reporting<'a, W: Write> {
    inner: &'a mut W,
    at: u64,
    total: u64,
    progress: &'a mut dyn FnMut(&Progress),
    last: u64,
}

impl<W: Write> Write for Reporting<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.at += n as u64;
        if self.at - self.last >= 64 << 20 || self.at == self.total {
            self.last = self.at;
            (self.progress)(&Progress {
                phase: "making",
                done: self.at,
                total: self.total,
            });
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests;
