//! The one system disk of an image on this computer.
//!
//! An image is published and installed with its system disk compressed, and Android runs from
//! the uncompressed one the host makes of it. Once that one is made and checked, nothing reads the
//! compressed disk any more: going back to the image, starting it on trial again and every later
//! start map the uncompressed one. So it goes, and a small file in the image's folder
//! ([`PLACE_FILE`]) says where the image's disk is. The uncompressed disk stays in the host's own
//! folder, whose rights it needs, and its record there names the image's folder, so that it goes
//! when the image does ([`Store::remove_gone`]).
//!
//! Both name the other from their own folder on, so the two still find each other after the
//! folder that holds both has moved.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::worker::image_system_disk;
use super::{read_json, write_json, Ready, Record, Store, RUNS};
use crate::file_write::sync_folder;

/// The file in an image's folder that says where its system disk is.
pub const PLACE_FILE: &str = "system.place.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    /// The name the image's own system disk had.
    instead_of: String,
    /// The uncompressed disk, from the image's folder on.
    file: PathBuf,
    /// The size of that file.
    bytes: u64,
}

/// `path` as it is reached from the folder `from`: by its relative path when both begin at the
/// same place, else as it is.
pub(super) fn from_folder(from: &Path, path: &Path) -> PathBuf {
    let (from, path) = (plain(from), plain(path));
    let shared = from
        .components()
        .zip(path.components())
        .take_while(|(a, b)| a == b)
        .count();
    // The root alone, or a drive, is no place the two share.
    let roots = |c: &Component| matches!(c, Component::Prefix(_) | Component::RootDir);
    if from.components().take(shared).all(|c| roots(&c)) {
        return path;
    }
    std::iter::repeat_n(
        Component::ParentDir,
        from.components().count().saturating_sub(shared),
    )
    .chain(path.components().skip(shared))
    .collect()
}

/// Where `said`, which [`from_folder`] gave for the folder `from`, is.
pub(super) fn same_place(from: &Path, said: &Path) -> PathBuf {
    from.join(said)
}

/// `path` in full, without links.
fn plain(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The record at `path`, when that is the name of one: the copies beside them are not read.
fn read_record(path: &Path) -> Option<Record> {
    path.extension()
        .is_some_and(|extension| extension == "json")
        .then(|| read_json(path))
        .flatten()
}

fn whole(file: &Path, bytes: u64) -> bool {
    fs::metadata(file).is_ok_and(|meta| meta.is_file() && meta.len() == bytes)
}

/// Whether the disk `name`, which the image in `dir` was installed with, is not in that folder
/// because the host has its uncompressed one, with its whole size.
pub fn is_elsewhere(dir: &Path, name: &str) -> bool {
    read_json::<Place>(&dir.join(PLACE_FILE))
        .is_some_and(|place| place.instead_of == name && whole(&dir.join(&place.file), place.bytes))
}

impl Store {
    /// Makes the checked disk `ready` of the image `version` in `dir` that image's one system
    /// disk: the one the image was installed with is removed. Returns the bytes that took, or 0
    /// when it was gone already.
    ///
    /// The notes of both folders are on the host's disk before anything is removed, so a computer
    /// that loses power in between has both disks, and the next look here goes on.
    pub fn keep_only(&self, version: &str, dir: &Path, ready: &Ready) -> Result<u64, String> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        let record_path = self.record_path(version);
        let mut record: Record = read_json(&record_path)
            .ok_or_else(|| format!("{} says nothing of the disk", record_path.display()))?;
        let image = from_folder(self.folder(), dir);
        if record.only_of.as_ref() != Some(&image) {
            record.only_of = Some(image);
            write_json(&record_path, &record)?;
        }
        let Some(source) = image_system_disk(dir) else {
            return Ok(0);
        };
        let place = Place {
            instead_of: source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            file: from_folder(dir, &ready.path),
            bytes: record.file_bytes,
        };
        let place_path = dir.join(PLACE_FILE);
        if read_json::<Place>(&place_path).as_ref() != Some(&place) {
            write_json(&place_path, &place)?;
        }
        if !is_elsewhere(dir, &place.instead_of) {
            return Err(format!(
                "{} does not lead to {}",
                place_path.display(),
                ready.path.display()
            ));
        }
        // The disk and its record have their names in the one folder, the note in the other.
        for folder in [self.folder(), dir] {
            sync_folder(folder)
                .map_err(|why| format!("flushing the folder {}: {why}", folder.display()))?;
        }
        let freed = fs::metadata(&source).map_or(0, |meta| meta.len());
        match fs::remove_file(&source) {
            Ok(()) => Ok(freed),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(why) => Err(format!("removing {}: {why}", source.display())),
        }
    }

    /// Whether the copy whose record is at `record_path` is the one system disk of an image that
    /// is still on this computer.
    pub(super) fn is_an_images_only(&self, record_path: &Path) -> bool {
        read_record(record_path)
            .and_then(|record| record.only_of)
            .is_some_and(|image| self.folder().join(image).join(PLACE_FILE).is_file())
    }

    /// Removes each copy that was the one system disk of an image which is no longer on this
    /// computer.
    pub fn remove_gone(&self) -> Vec<PathBuf> {
        let _run = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(entries) = fs::read_dir(self.folder()) else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        for record_path in entries.flatten().map(|entry| entry.path()) {
            let was_an_images =
                read_record(&record_path).is_some_and(|record| record.only_of.is_some());
            if !was_an_images || self.is_an_images_only(&record_path) {
                continue;
            }
            // The record is the copy's name with `.json` after it. It goes last: while a program
            // still has the copy open, it says what the copy was.
            let copy = record_path.with_extension("");
            match fs::remove_file(&copy) {
                Err(why) if why.kind() != io::ErrorKind::NotFound => continue,
                _ => {}
            }
            if fs::remove_file(&record_path).is_ok() {
                removed.push(copy);
            }
        }
        removed
    }
}
