//! What of an image's disk in pieces is whose: the lists that are made with the image, of its files.
//!
//! - Which app each piece is of ([`features`]), in the form that every subsystem has (`dsx_files::features`). The
//!   layout gives each app's folder pieces of its own ([`app_of`]), so an app comes and goes alone.
//! - Which pieces a start of Android may need beyond those that some recorded starts read ([`super::reserve`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Seek, SeekFrom};

use dsx_files::features::{self, Feature, Places};
use dsx_files::file_pieces::{pieces_of, Placed};
use dsx_files::pieces::PIECE;

use super::disk::DiskPlan;

/// The list of the apps' pieces, in the image's folder.
pub const FEATURES_FILE: &str = "system.pieces.features";

/// The folder of the app that the file at `path` of a partition is of. None for what is no app's.
pub fn app_of(path: &str) -> Option<&str> {
    let inside = path.strip_prefix("/system").unwrap_or(path);
    let rest = ["/app/", "/priv-app/"]
        .iter()
        .find_map(|folder| inside.strip_prefix(folder))?;
    let name = rest.split_once('/')?.0;
    let end = path.len() - rest.len() + name.len();
    Some(&path[..end])
}

/// A disk in pieces as a file, for who reads what is in it.
pub trait Disk: Read + Seek {}
impl<T: Read + Seek> Disk for T {}

fn read(disk: &mut dyn Disk, file: &Placed) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; usize::try_from(file.size).map_err(io::Error::other)?];
    disk.seek(SeekFrom::Start(file.start))?;
    disk.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The apps of the disk `disk`, which `plan` laid out, each with the name of its package.
pub fn features(plan: &DiskPlan, disk: &mut dyn Disk) -> Result<Vec<u8>, String> {
    let files = plan.files();
    let mut apps: BTreeMap<(String, String), Vec<&Placed>> = BTreeMap::new();
    for file in &files {
        let (partition, _) = partition_of(&file.path);
        if let Some(app) = app_of(&file.path[partition.len()..]) {
            let whose = (partition.to_owned(), app.to_owned());
            apps.entry(whose).or_default().push(file);
        }
    }
    let mut all = Vec::with_capacity(apps.len());
    for ((partition, folder), files) in apps {
        let pieces = pieces_of(files.iter().copied());
        let (Some(first), Some(last)) = (pieces.first(), pieces.last()) else {
            continue;
        };
        let apk = files.iter().find(|file| file.path.ends_with(".apk"));
        let package = apk.and_then(|apk| {
            let bytes = read(disk, apk).ok()?;
            crate::apk_info::identity(io::Cursor::new(bytes)).ok()
        });
        // One whose APK says nothing keeps its folder's name.
        let folder_name = folder.rsplit('/').next().unwrap_or(&folder).to_owned();
        let name = package.map_or(folder_name, |package| package.package);
        if name.is_empty() {
            return Err(format!("{partition}{folder} has no name"));
        }
        all.push(Feature {
            apps: vec![name.clone()],
            name,
            pieces: *first..last + 1,
            needs: Vec::new(),
        });
    }
    all.sort_by_key(|one| one.pieces.start);
    // The layout keeps them apart. A piece of two would go with one of them, and be missed by the other.
    let apart = |two: &[Feature]| two[0].pieces.end <= two[1].pieces.start;
    if let Some(two) = all.windows(2).find(|two| !apart(two)) {
        return Err(format!(
            "{} and {} have a piece in common",
            two[0].name, two[1].name
        ));
    }
    let places = Places {
        blocks: Vec::new(),
        end: plan.disk_bytes,
    };
    features::bytes(&all, &places).map_err(|why| why.to_string())
}

/// The partition that a path of [`DiskPlan::files`] begins with, and the rest.
fn partition_of(path: &str) -> (&str, &str) {
    path.split_at(path.find('/').unwrap_or(path.len()))
}

/// The pieces of the default apps in the list `list`, and the names of those that it has not.
pub fn default_apps(list: Vec<u8>) -> io::Result<(BTreeSet<u64>, Vec<&'static str>)> {
    let list = features::Features::open(list)?;
    let mut missing = super::apps::DEFAULT_APPS.to_vec();
    let mut pieces = BTreeSet::new();
    for one in 0..list.count() {
        let app = list.get(one)?;
        if let Some(at) = missing.iter().position(|name| *name == app.name) {
            missing.remove(at);
            pieces.extend(app.pieces);
        }
    }
    Ok((pieces, missing))
}

/// How much of the disk `pieces` are, in MiB.
pub fn mib(pieces: &BTreeSet<u64>) -> u64 {
    (pieces.len() as u64 * PIECE) >> 20
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr38_a_file_is_of_the_app_whose_folder_it_is_in() {
        let app = "/system/priv-app/Settings";
        for path in [
            "/system/priv-app/Settings/Settings.apk",
            "/system/priv-app/Settings/oat/arm64/Settings.odex",
        ] {
            assert_eq!(app_of(path), Some(app));
        }
        assert_eq!(app_of("/app/Clock/Clock.apk"), Some("/app/Clock"));
        for nobodys in [
            "/system/priv-app",
            "/system/app/readme",
            "/system/etc/app/x/y",
            "/system/framework/framework-res.apk",
            "",
        ] {
            assert_eq!(app_of(nobodys), None, "{nobodys}");
        }
    }
}
