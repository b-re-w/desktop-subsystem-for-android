//! Plain files on Linux and the Mac, opened without following a link at their name.

use std::fs::{File, Metadata, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

/// Nothing is held: a host here writes the file with its user's own rights.
#[derive(Debug)]
pub struct Folders;

pub fn folders(root: &Path, inner: &Path) -> Result<Folders, String> {
    let below = inner
        .strip_prefix(root)
        .map_err(|_| format!("{} is not inside {}", inner.display(), root.display()))?;
    let mut at = root.to_path_buf();
    is_folder(&at)?;
    for name in below {
        at.push(name);
        match std::fs::create_dir(&at) {
            Err(why) if why.kind() != ErrorKind::AlreadyExists => {
                return Err(format!("making {}: {why}", at.display()));
            }
            _ => is_folder(&at)?,
        }
    }
    Ok(Folders)
}

fn is_folder(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(what) if what.is_dir() => Ok(()),
        Ok(_) => Err(format!(
            "{} is a link or a file, where a folder was expected",
            path.display()
        )),
        Err(why) => Err(format!("reading {}: {why}", path.display())),
    }
}

pub fn check(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(what) => is_plain(path, &what),
        Err(why) if why.kind() == ErrorKind::NotFound => Ok(()),
        Err(why) => Err(format!("reading {}: {why}", path.display())),
    }
}

fn is_plain(path: &Path, what: &Metadata) -> Result<(), String> {
    if what.is_symlink() {
        return Err(format!(
            "{} is a link to somewhere else, which is not followed",
            path.display()
        ));
    }
    if !what.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    if what.nlink() > 1 {
        return Err(format!(
            "{} has other names on the disk (a hard link), so it is left alone",
            path.display()
        ));
    }
    Ok(())
}

pub fn append(path: &Path) -> Result<File, String> {
    open(path, OpenOptions::new().create(true).append(true))
}

pub fn read(path: &Path) -> Result<File, String> {
    open(path, OpenOptions::new().read(true))
}

fn open(path: &Path, how: &mut OpenOptions) -> Result<File, String> {
    // A pipe with this name that nothing uses does not hold the caller.
    let file = how
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|why| format!("opening {}: {why}", path.display()))?;
    let what = file
        .metadata()
        .map_err(|why| format!("reading {}: {why}", path.display()))?;
    is_plain(path, &what)?;
    Ok(file)
}
