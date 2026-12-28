//! The hashes of the image's own apps, for Android's network watchlist.
//!
//! Once a day, and at once on a new `/data`, Android's network watchlist service reports the
//! SHA-256 of the APK of every app: it reads the whole of each, some 500 MiB of the system's
//! disk. It takes a hash from a cache instead (`FileHashCache`, `/data/system/file_hash_cache`,
//! with `config_watchlistUseFileHashesCache`): a line for each file, `<path>,<ctime in
//! seconds>,<SHA-256 in hex>`, which counts as long as the file's ctime is that one.
//!
//! The image's files have the same times in every build, so the ctime alone does not tell a file
//! from the one another image had in its place. The cache therefore never outlives a boot: it is
//! in a tmpfs folder ([`FOLDER`]), and `dsa-watchlist.rc` puts a link to it where Android looks,
//! in place of anything there. Each boot, `dsa-channeld --apk-hashes` writes it anew from the
//! table the image carries ([`TABLE`]), made of the very files the image was built from.
//!
//! An app gets a line only when the file at its path is certainly the image's ([`is_the_images`]):
//! nothing is laid over it (the Google apps, telephony), an APEX is the one the image shipped and
//! not an update of it, and the size is the table's. Every other file is Android's to read, as
//! are the apps the user installs.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

/// The command line mode init runs once in each boot, before system_server runs.
pub const MODE: &str = "--apk-hashes";

/// The image's table: `<SHA-256 in hex> <size> <path>` a line.
pub const TABLE: &str = "/system/etc/dsa/apk-hashes";

/// The tmpfs folder init makes for the cache (`dsa-watchlist.rc`).
pub const FOLDER: &str = "/dev/dsa_apk_hashes";

/// The cache in [`FOLDER`].
pub const CACHE: &str = "file_hash_cache";

/// What apexd says of the APEXes: which are active, and which of those the image shipped.
pub const APEX_LIST: &str = "/apex/apex-info-list.xml";

/// Where the image's partitions are mounted. `/system` is in the root file system.
const PARTITIONS: [&str; 6] = ["/", "/system", "/system_ext", "/product", "/vendor", "/odm"];

/// One mount of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// Where it is mounted.
    pub point: String,
    /// An overlay's folders, the topmost first; `None` for any other file system.
    pub layers: Option<Vec<String>>,
}

/// The mounts `mountinfo` lists, a later one above an earlier one.
pub fn mounts(mountinfo: &str) -> Vec<Mount> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (mount, file_system) = line.split_once(" - ")?;
            let point = mount.split(' ').nth(4)?.to_string();
            let mut fields = file_system.split(' ');
            let kind = fields.next()?;
            let options = fields.nth(1).unwrap_or_default();
            let layers = (kind == "overlay").then(|| {
                // A folder that is written to comes above all the others.
                ["upperdir=", "lowerdir="]
                    .into_iter()
                    .flat_map(|name| options.split(',').filter_map(move |o| o.strip_prefix(name)))
                    .flat_map(|folders| folders.split(':'))
                    .map(str::to_string)
                    .collect()
            });
            Some(Mount { point, layers })
        })
        .collect()
}

/// The modules whose active APEX is the one the image shipped, by [`APEX_LIST`].
pub fn shipped_modules(list: &str) -> BTreeSet<String> {
    list.split("<apex-info ")
        .skip(1)
        .filter_map(|rest| {
            let element = rest.split('>').next()?;
            let value = |name: &str| {
                let start = element.find(&format!("{name}=\""))? + name.len() + 2;
                element[start..].split('"').next()
            };
            (value("isFactory") == Some("true") && value("isActive") == Some("true"))
                .then(|| value("moduleName").map(str::to_string))
                .flatten()
        })
        .collect()
}

/// What is left of `path` below `point`, with its slash, when `path` is under it.
fn below<'a>(path: &'a str, point: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(point.trim_end_matches('/'))?;
    rest.starts_with('/').then_some(rest)
}

/// Whether the file at `path` is the image's own, given the mounts and the APEXes the image
/// shipped that are active. `exists` says whether there is a file at a path; a path it cannot
/// look at counts as one that is there.
pub fn is_the_images(
    path: &str,
    mounts: &[Mount],
    shipped: &BTreeSet<String>,
    exists: &dyn Fn(&str) -> io::Result<bool>,
) -> bool {
    let module = path
        .strip_prefix("/apex/")
        .and_then(|rest| rest.split('/').next());
    if module.is_some_and(|module| !shipped.contains(module)) {
        return false;
    }
    let home = module.map(|module| format!("/apex/{module}"));
    for mount in mounts.iter().rev() {
        // Something laid over the file itself, and not over a folder it is in.
        if mount.point == path {
            return false;
        }
        let Some(rest) = below(path, &mount.point) else {
            continue;
        };
        match &mount.layers {
            // The file is the topmost folder's that has it; the mount's own folder among them is
            // what the mount below shows.
            Some(layers) => {
                let mut layers = layers.iter();
                loop {
                    match layers.next() {
                        Some(layer) if *layer == mount.point => break,
                        Some(layer) if matches!(exists(&format!("{layer}{rest}")), Ok(false)) => {}
                        _ => return false,
                    }
                }
            }
            None => {
                let its_own = match &home {
                    Some(home) => mount.point == *home,
                    None => PARTITIONS.contains(&mount.point.as_str()),
                };
                // Two at one place: one hides the image's.
                let alone = mount.point == "/"
                    || mounts.iter().filter(|m| m.point == mount.point).count() == 1;
                return its_own && alone;
            }
        }
    }
    false
}

/// What [`cache`] made of a table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cache {
    /// The cache's text.
    pub text: String,
    /// How many files it speaks of.
    pub files: usize,
    /// The files of the table left for Android to read, each with why.
    pub left: BTreeMap<String, String>,
}

/// The cache for the files of `table` that `own` says are the image's. `stat` gives a file's
/// size and its ctime in seconds.
pub fn cache(
    table: &str,
    own: &dyn Fn(&str) -> bool,
    stat: &dyn Fn(&str) -> io::Result<(u64, i64)>,
) -> Cache {
    let mut made = Cache::default();
    for line in table.lines() {
        let mut fields = line.splitn(3, ' ');
        let (Some(hash), Some(size), Some(path)) = (fields.next(), fields.next(), fields.next())
        else {
            made.left
                .insert(line.to_string(), "not a line of the table".to_string());
            continue;
        };
        let whole = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        let why = if !whole || !path.starts_with('/') || path.contains(',') {
            "not a line of the table".to_string()
        } else if !own(path) {
            "another file is in its place".to_string()
        } else {
            match stat(path) {
                Ok((found, ctime)) if size.parse() == Ok(found) => {
                    made.text += &format!("{path},{ctime},{hash}\n");
                    made.files += 1;
                    continue;
                }
                Ok((found, _)) => format!("it has {found} bytes, not {size}"),
                Err(why) => why.to_string(),
            }
        };
        made.left.insert(path.to_string(), why);
    }
    made
}

/// Writes the cache of this boot, and says what it holds. The exit status, which is 0 whatever
/// happened: without a cache Android reads the files itself.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn run(say: &dyn Fn(&str)) -> i32 {
    match write(
        TABLE,
        "/proc/self/mountinfo",
        APEX_LIST,
        std::path::Path::new(FOLDER),
    ) {
        Ok(made) => {
            let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
            for why in made.left.values() {
                *reasons.entry(why).or_default() += 1;
            }
            let left: String = reasons
                .iter()
                .map(|(why, count)| format!("; {count} left to Android: {why}"))
                .collect();
            say(&format!("app hashes: {} of the image's{left}", made.files));
        }
        Err(why) => say(&format!(
            "app hashes: Android reads every app itself: {why}"
        )),
    }
    0
}

/// Writes the cache for `table` into `folder`, whole or not at all.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn write(
    table: &str,
    mountinfo: &str,
    apex_list: &str,
    folder: &std::path::Path,
) -> io::Result<Cache> {
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let at =
        |path: &str, error: io::Error| io::Error::new(error.kind(), format!("{path}: {error}"));
    let text = fs::read_to_string(table).map_err(|e| at(table, e))?;
    let mounts = mounts(&fs::read_to_string(mountinfo).map_err(|e| at(mountinfo, e))?);
    // Without apexd's word no APEX counts as the image's.
    let shipped = shipped_modules(&fs::read_to_string(apex_list).unwrap_or_default());
    let exists = |path: &str| match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    let made = cache(
        &text,
        &|path| is_the_images(path, &mounts, &shipped, &exists),
        &|path| fs::metadata(path).map(|m| (m.len(), m.ctime())),
    );
    let partial = folder.join(".partial");
    let to = folder.join(CACHE);
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)
        .and_then(|mut file| file.write_all(made.text.as_bytes()))
        .and_then(|()| fs::rename(&partial, &to))
        .map_err(|e| at(&to.display().to_string(), e))?;
    Ok(made)
}
