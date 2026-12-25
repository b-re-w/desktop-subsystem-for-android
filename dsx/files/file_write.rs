//! Writing a file so that a reader never sees half of it, the same on every host.
//!
//! The content goes to a second file next to the target, which then takes the target's place
//! in one step. A reader sees the old content or the new, never a part.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

#[cfg_attr(windows, path = "file_write.mingw.rs")]
#[cfg_attr(unix, path = "file_write.posix.rs")]
mod host;

/// Returns when the names in `folder` are on the disk, such as one that a file just got.
pub fn sync_folder(folder: &Path) -> io::Result<()> {
    // The folder of a path that is only a name.
    if folder.as_os_str().is_empty() {
        return host::sync_folder(Path::new("."));
    }
    host::sync_folder(folder)
}

/// Writes `content` to `path`, replacing what is there. `partial_extension` is the extension
/// of the file written first and renamed over `path` (`path` with its extension replaced).
///
/// This is for what can be made or asked for again. A computer that loses its power soon after may have
/// the new name without the content. What cannot be made again takes [`replace_on_disk`], which waits
/// for the disk.
pub fn replace(path: &Path, content: &[u8], partial_extension: &str) -> io::Result<()> {
    let partial = path.with_extension(partial_extension);
    fs::write(&partial, content)?;
    fs::rename(&partial, path)
}

/// Like [`replace`], and the folder that holds `path` is made first when it is missing.
pub fn replace_in_new_folder(
    path: &Path,
    content: &[u8],
    partial_extension: &str,
) -> io::Result<()> {
    if let Some(folder) = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        fs::create_dir_all(folder)?;
    }
    replace(path, content, partial_extension)
}

/// Like [`replace_in_new_folder`], and the new content and its name are on the disk when it returns:
/// for a file that says which of the user's data counts, so that a computer which loses its power has
/// the old content or the new one, and never an empty file.
pub fn replace_on_disk(path: &Path, content: &[u8], partial_extension: &str) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new(""));
    if !folder.as_os_str().is_empty() {
        fs::create_dir_all(folder)?;
    }
    let partial = path.with_extension(partial_extension);
    let mut file = fs::File::create(&partial)?;
    file.write_all(content)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&partial, path)?;
    sync_folder(folder)
}

/// Like [`replace`], and nothing is written when `path` already holds exactly `content`.
pub fn replace_if_changed(path: &Path, content: &[u8], partial_extension: &str) -> io::Result<()> {
    if fs::read(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    replace(path, content, partial_extension)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("dsa-file-write-{name}-{}", std::process::id()))
    }

    #[test]
    fn d9_a_replaced_file_holds_the_new_content_and_leaves_no_partial_file() {
        let dir = folder("replace");
        let path = dir.join("record.txt");
        replace_in_new_folder(&path, b"one", "txt.new").unwrap();
        replace_in_new_folder(&path, b"two", "txt.new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(!dir.join("record.txt.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn x_fr6_a_file_that_goes_to_the_disk_is_replaced_whole() {
        let dir = folder("disk");
        let path = dir.join("inner").join("place.txt");
        replace_on_disk(&path, b"one", "new").unwrap();
        replace_on_disk(&path, b"two", "new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(!path.with_extension("new").exists());
        sync_folder(&dir).unwrap();
        assert!(sync_folder(&dir.join("none")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn d9_a_file_that_already_holds_the_content_is_not_written_again() {
        let dir = folder("changed");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("icon.png");
        replace_if_changed(&path, b"png", "partial").unwrap();
        let first = fs::metadata(&path).unwrap().modified().unwrap();
        replace_if_changed(&path, b"png", "partial").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), first);
        replace_if_changed(&path, b"other", "partial").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"other");
        let _ = fs::remove_dir_all(&dir);
    }
}
