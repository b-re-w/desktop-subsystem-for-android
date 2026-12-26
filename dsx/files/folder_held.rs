//! What the files of a guest take of the disk, for a kernel that is to keep them within a limit.
//!
//! The kernel counts on from this number by itself (`limit.c` of its `hosted_data`), so both count a file
//! alike: whole pages up to its end, or where it has holes only its pieces of 64 KiB that have room.

use std::fs::{DirEntry, File, Metadata};
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::host;

const PAGE: u64 = 4 << 10;
const PIECE: u64 = 64 << 10;

/// At most so many threads ask the disk at once.
const THREADS: usize = 4;

/// What the files in the folders of `contents` take, while nothing writes to them. 0 when there is no such
/// folder yet.
pub fn held(contents: &Path) -> Result<u64> {
    let mut folders = Vec::new();
    match std::fs::read_dir(contents) {
        Ok(listed) => {
            for folder in listed {
                let folder = folder?;
                if folder.file_type()?.is_dir() {
                    folders.push(folder.path());
                }
            }
        }
        Err(why) if why.kind() == ErrorKind::NotFound => return Ok(0),
        Err(why) => return Err(why),
    }
    let next = AtomicUsize::new(0);
    let count = || -> Result<u64> {
        let mut bytes = 0;
        while let Some(folder) = folders.get(next.fetch_add(1, Ordering::Relaxed)) {
            bytes += in_folder(folder)?;
        }
        Ok(bytes)
    };
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..THREADS.min(folders.len()))
            .map(|_| scope.spawn(count))
            .collect();
        let mut bytes = count()?;
        for other in others {
            bytes += other
                .join()
                .map_err(|_| Error::other("a thread that counted files ended early"))??;
        }
        Ok(bytes)
    })
}

fn in_folder(folder: &PathBuf) -> Result<u64> {
    let mut bytes = 0;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        // Of a link this is what the link is. On Windows the list of the folder has it already.
        let about = entry.metadata()?;
        if about.is_file() && about.len() > 0 {
            bytes += of_file(&entry, &about)?;
        }
    }
    Ok(bytes)
}

fn of_file(entry: &DirEntry, about: &Metadata) -> Result<u64> {
    let length = about.len();
    if may_have_holes(about) {
        if let Some(bytes) = in_pieces(&File::open(entry.path())?, length)? {
            return Ok(bytes);
        }
    }
    Ok(length.next_multiple_of(PAGE))
}

#[cfg(windows)]
fn may_have_holes(about: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_SPARSE_FILE;
    about.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0
}

#[cfg(not(windows))]
fn may_have_holes(about: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    about.blocks().saturating_mul(512) < about.len()
}

/// `None` for a file without a hole.
fn in_pieces(file: &File, length: u64) -> Result<Option<u64>> {
    let (mut at, mut counted, mut bytes, mut holes) = (0, 0, 0, false);
    while at < length {
        let hole = host::hole(file, at..length)?;
        let (begins, ends) = hole.map_or((length, length), |hole| (hole.start, hole.end));
        holes |= begins < length;
        if begins > at {
            // Two parts of one piece are one.
            let first = (at / PIECE * PIECE).max(counted);
            let last = begins.next_multiple_of(PIECE);
            bytes += last.saturating_sub(first);
            counted = last.max(counted);
        }
        if ends <= at {
            break;
        }
        at = ends;
    }
    Ok(holes.then_some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_fr15_what_files_take_is_counted_in_pages_and_without_holes() {
        let contents = std::env::temp_dir().join(format!("dsx-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&contents);
        assert_eq!(held(&contents).unwrap(), 0);
        for folder in 0..6 {
            let folder = contents.join(format!("{folder:x}"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("empty"), "").unwrap();
            std::fs::write(folder.join("one"), "x").unwrap();
            std::fs::write(folder.join("two"), vec![1; PAGE as usize + 1]).unwrap();
        }
        assert_eq!(held(&contents).unwrap(), 6 * 3 * PAGE);
        let file = File::create(contents.join("0/holes")).unwrap();
        let known = Default::default();
        host::skip(&file, &known, 0, 64 << 20, 1).unwrap();
        host::write_at(&file, &known, 64 << 20, b"x").unwrap();
        file.sync_all().unwrap();
        assert_eq!(held(&contents).unwrap(), 6 * 3 * PAGE + PIECE);
        std::fs::remove_dir_all(&contents).unwrap();
    }
}
