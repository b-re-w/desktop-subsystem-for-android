//! Removing what only Android's VM of earlier releases used. Which files those are is each
//! host's; a user's disk of the VM is never among them, since it holds their data.

use std::io;
use std::path::{Path, PathBuf};

/// Removes each file and folder of `paths`, which nothing uses since Android's kernel is a program
/// of the host. Returns a line for the service's log for each thing removed, and for each that
/// stays and why. One that is not there costs a look at its name.
pub fn remove(paths: impl IntoIterator<Item = PathBuf>) -> Vec<String> {
    paths
        .into_iter()
        .filter_map(|path| match remove_one(&path) {
            Ok(()) => Some(format!(
                "removed {}, which only Android's VM used",
                path.display()
            )),
            Err(why) if why.kind() == io::ErrorKind::NotFound => None,
            Err(why) => Some(format!(
                "{}, which only Android's VM used, stays until the next start: {why}",
                path.display()
            )),
        })
        .collect()
}

/// A link is removed itself, and what it names stays.
fn remove_one(path: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr9_files_and_folders_go_and_what_is_not_there_is_not_mentioned() {
        let dir = std::env::temp_dir().join(format!("dsa-leftovers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("copies");
        std::fs::create_dir_all(folder.join("17.0.1")).unwrap();
        let file = dir.join("pstore.img");
        std::fs::write(&file, "a VM's").unwrap();
        std::fs::write(dir.join("data.img"), "the user's").unwrap();
        let paths = [folder, file, dir.join("zram-backing.img")];
        let notes = remove(paths.clone());
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(paths.iter().all(|path| !path.exists()));
        assert!(dir.join("data.img").exists());
        assert!(remove(paths).is_empty(), "a second start");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
