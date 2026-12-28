//! What of an image's disk in pieces is whose: the lists that are made with the image, of its files.
//!
//! - Which app each piece is of ([`features`]), in the form that every subsystem has (`dsx_files::features`). The
//!   layout gives each app's folder pieces of its own ([`app_of`]), so an app comes and goes alone.
//! - Which pieces a start of Android may need beyond those that some recorded starts read ([`needed`]). Two starts of
//!   the same Android read some hundred pieces that differ, so no record says what the next one reads. It is the rest
//!   of each file that a start read some of, and what the file systems themselves are made of.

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

/// The pieces that a start may need where recorded starts read `read`: those, the rest of each file that has one of
/// them, and what the file systems are made of. An APK is left out: every one is opened as Android looks for the
/// apps there are, which reads its end alone, and that is recorded.
pub fn needed(plan: &DiskPlan, read: &BTreeSet<u64>) -> BTreeSet<u64> {
    let files = plan.files();
    let begun = files
        .iter()
        .filter(|file| file.is_in(read) && !file.path.ends_with(".apk"));
    let mut all = pieces_of(begun);
    all.extend(pieces_of(&plan.own()));
    all.extend(read);
    all
}

/// The pieces of what a start can name by itself: the programs of the services that init knows, the libraries they are
/// linked with, however far, and every file of the settings' folders. For comparing with [`needed`]: what a program
/// opens by a name that it makes up is not among them.
pub fn named(plan: &DiskPlan, disk: &mut dyn Disk) -> io::Result<BTreeSet<u64>> {
    let files = plan.files();
    let mut by_path: BTreeMap<String, &Placed> = BTreeMap::new();
    let mut by_name: BTreeMap<&str, Vec<&Placed>> = BTreeMap::new();
    for file in &files {
        by_path.insert(guest_path(&file.path), file);
        let name = file.path.rsplit('/').next().unwrap_or_default();
        by_name.entry(name).or_default().push(file);
    }
    let mut found: BTreeSet<&str> = BTreeSet::new();
    let mut left: Vec<&Placed> = Vec::new();
    for (path, file) in &by_path {
        if path.contains("/etc/") {
            found.insert(&file.path);
        }
        if !path.ends_with(".rc") {
            continue;
        }
        let text = read(disk, file)?;
        for line in String::from_utf8_lossy(&text).lines() {
            let mut words = line.split_whitespace();
            if words.next() == Some("service") {
                let program = words.nth(1).and_then(|program| by_path.get(program));
                left.extend(program.copied());
            }
        }
    }
    while let Some(program) = left.pop() {
        if !found.insert(&program.path) {
            continue;
        }
        for library in linked_with(&read(disk, program)?) {
            left.extend(by_name.get(library.as_str()).into_iter().flatten());
        }
    }
    let chosen = files.iter().filter(|file| found.contains(&*file.path));
    Ok(pieces_of(chosen))
}

/// The path that Android has for a file of [`DiskPlan::files`]: the system partition is its root.
fn guest_path(path: &str) -> String {
    let (partition, rest) = partition_of(path);
    let name = partition.strip_suffix("_a").unwrap_or(partition);
    match name {
        "system" => rest.to_owned(),
        _ => format!("/{name}{rest}"),
    }
}

/// The libraries that an ELF program of 64 bits says it is linked with. None for anything else.
fn linked_with(elf: &[u8]) -> Vec<String> {
    const DYNAMIC: u32 = 2;
    const LOAD: u32 = 1;
    const NEEDED: u64 = 1;
    const STRINGS: u64 = 5;
    let word = |at: usize| {
        let bytes = elf.get(at..at.checked_add(8)?)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    };
    let list = || {
        if !elf.starts_with(b"\x7fELF\x02\x01") {
            return None;
        }
        let headers = usize::try_from(word(32)?).ok()?;
        let count = usize::from(u16::from_le_bytes(elf.get(56..58)?.try_into().ok()?));
        // Each header: its kind, where it is in the file, where in memory, and how long it is in the file.
        let header = |index: usize| {
            let at = headers.checked_add(index * 56)?;
            let kind = word(at)? as u32;
            Some((kind, word(at + 8)?, word(at + 16)?, word(at + 32)?))
        };
        let all: Vec<_> = (0..count).filter_map(header).collect();
        let (_, at, _, length) = *all.iter().find(|one| one.0 == DYNAMIC)?;
        let (at, length) = (usize::try_from(at).ok()?, usize::try_from(length).ok()?);
        let entries = (at..at.checked_add(length)?).step_by(16);
        let entries: Vec<(u64, u64)> = entries
            .map_while(|at| Some((word(at)?, word(at + 8)?)))
            .take_while(|(what, _)| *what != 0)
            .collect();
        let strings = entries.iter().find(|(what, _)| *what == STRINGS)?.1;
        let (_, file, memory, _) = *(all.iter()).find(|(kind, _, memory, size)| {
            *kind == LOAD && (*memory..memory.saturating_add(*size)).contains(&strings)
        })?;
        let strings = usize::try_from(strings - memory + file).ok()?;
        let name = |offset: u64| {
            let rest = elf.get(strings.checked_add(usize::try_from(offset).ok()?)?..)?;
            let end = rest.iter().position(|byte| *byte == 0)?;
            Some(String::from_utf8_lossy(&rest[..end]).into_owned())
        };
        let needed = entries.iter().filter(|(what, _)| *what == NEEDED);
        Some(needed.filter_map(|(_, offset)| name(*offset)).collect())
    };
    list().unwrap_or_default()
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
        assert_eq!(guest_path("system_a/system/bin/sh"), "/system/bin/sh");
        assert_eq!(guest_path("vendor_a/bin/hw/x"), "/vendor/bin/hw/x");
    }

    /// A program with one segment that begins at 0x1000 in memory, linked with `names`.
    fn program(names: &[&str]) -> Vec<u8> {
        const HEADERS: usize = 64;
        let dynamic = HEADERS + 2 * 56;
        let strings = dynamic + (names.len() + 2) * 16;
        let mut text = vec![0u8];
        let mut entries: Vec<[u64; 2]> = Vec::new();
        for name in names {
            entries.push([1, text.len() as u64]);
            text.extend_from_slice(name.as_bytes());
            text.push(0);
        }
        entries.extend([[5, 0x1000 + strings as u64], [0, 0]]);
        let length = (strings + text.len()) as u64;
        let mut elf = vec![0u8; dynamic];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[32..40].copy_from_slice(&(HEADERS as u64).to_le_bytes());
        elf[56..58].copy_from_slice(&2u16.to_le_bytes());
        let mut header = |number: usize, kind: u64, at: u64, size: u64| {
            for (field, value) in [(0, kind), (8, at), (16, 0x1000 + at), (32, size)] {
                let to = HEADERS + number * 56 + field;
                elf[to..to + 8].copy_from_slice(&value.to_le_bytes());
            }
        };
        header(0, 1, 0, length);
        header(1, 2, dynamic as u64, (entries.len() * 16) as u64);
        for number in entries.iter().flatten() {
            elf.extend_from_slice(&number.to_le_bytes());
        }
        elf.extend_from_slice(&text);
        elf
    }

    #[test]
    fn x_nfr11_a_program_says_which_libraries_it_is_linked_with() {
        let elf = program(&["libc.so", "libbinder.so"]);
        assert_eq!(linked_with(&elf), ["libc.so", "libbinder.so"]);
        assert!(linked_with(&program(&[])).is_empty());
        assert!(linked_with(b"#!/system/bin/sh").is_empty());
        // One that was cut off anywhere says less, and never stops who reads it.
        for end in 0..elf.len() {
            assert!(linked_with(&elf[..end]).len() <= 2);
        }
    }
}
