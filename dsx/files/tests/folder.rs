//! A host folder as the guest's kernel reads it.
#![cfg(any(windows, target_os = "linux"))]

use dsx_files::file_share::ninep::errno;
use dsx_files::folder::{Folders, FILE, FOLDER};
use std::path::{Path, PathBuf};

/// A folder of the test's own, gone when it ends. It has a file, a folder with a file, and
/// beside it there is a file that is not in it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let own = std::env::temp_dir().join(format!("dsx-folder-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&own);
        std::fs::create_dir_all(own.join("shared/inner")).unwrap();
        std::fs::write(own.join("shared/word.txt"), b"from the host\n").unwrap();
        std::fs::write(own.join("shared/inner/deep.txt"), b"deep").unwrap();
        std::fs::write(own.join("secret.txt"), b"not shared").unwrap();
        Self(own)
    }

    fn folders(&self) -> Folders {
        Folders::new(&[("docs".into(), self.0.join("shared"))]).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The names `list` gives with room for `room` bytes at a time, with their ids and kinds.
fn names(folders: &Folders, open: u64, room: usize) -> Vec<(String, u64, u32)> {
    let mut found = Vec::new();
    let mut buffer = vec![0u8; room];
    loop {
        let len = folders.list(open, found.len() as u64, &mut buffer).unwrap();
        if len == 0 {
            found.sort();
            return found;
        }
        let mut at = 0;
        while at < len {
            let word = |from: usize| u32::from_ne_bytes(buffer[from..from + 4].try_into().unwrap());
            let id = u64::from_ne_bytes(buffer[at..at + 8].try_into().unwrap());
            let end = at + 16 + word(at + 12) as usize;
            let name = std::str::from_utf8(&buffer[at + 16..end]).unwrap();
            found.push((name.to_owned(), id, word(at + 8)));
            at = end.next_multiple_of(8);
        }
    }
}

#[test]
fn fr29_a_file_is_read_as_the_host_has_it() {
    let scratch = Scratch::new("read");
    let folders = scratch.folders();
    let docs = folders.find("docs").unwrap();
    assert_eq!(folders.find("other"), Err(errno::ENOENT));

    let about = folders.look(docs, b"/word.txt").unwrap();
    assert_eq!((about.kind, about.size, about.links), (FILE, 14, 1));
    let (open, at_open) = folders.open(docs, b"/word.txt").unwrap();
    assert_eq!(at_open, about);
    let mut bytes = [0u8; 32];
    assert_eq!(folders.read(open, 0, &mut bytes), Ok(14));
    assert_eq!(&bytes[..14], b"from the host\n");
    assert_eq!(folders.read(open, 9, &mut bytes[..2]), Ok(2));
    assert_eq!(&bytes[..2], b"ho");
    assert_eq!(folders.read(open, 14, &mut bytes), Ok(0));

    // What a program of the host writes is there at once, and so is the new size.
    std::fs::write(scratch.0.join("shared/word.txt"), b"longer than it was").unwrap();
    assert_eq!(folders.about(open).unwrap().size, 18);
    assert_eq!(folders.read(open, 12, &mut bytes), Ok(6));
    assert_eq!(&bytes[..6], b"it was");

    // The host may take the file away while the guest has it open.
    std::fs::remove_file(scratch.0.join("shared/word.txt")).unwrap();
    assert_eq!(folders.read(open, 0, &mut bytes), Ok(18));
    assert_eq!(folders.look(docs, b"/word.txt"), Err(errno::ENOENT));
    folders.close(open);
    assert_eq!(folders.read(open, 0, &mut bytes), Err(errno::EBADF));
}

#[test]
fn fr29_a_folder_lists_its_names_with_what_they_are() {
    let scratch = Scratch::new("list");
    for number in 0..300 {
        std::fs::write(scratch.0.join(format!("shared/inner/{number}")), b"").unwrap();
    }
    let folders = scratch.folders();
    let (root, about) = folders.open(0, b"/").unwrap();
    assert_eq!(about.kind, FOLDER);
    let inner = folders.look(0, b"/inner").unwrap();
    let word = folders.look(0, b"/word.txt").unwrap();
    assert_eq!(
        names(&folders, root, 4096),
        [
            ("inner".to_owned(), inner.id, FOLDER),
            ("word.txt".to_owned(), word.id, FILE)
        ]
    );
    let (open, _) = folders.open(0, b"/inner").unwrap();
    let few = names(&folders, open, 64);
    assert_eq!(few.len(), 301);
    assert_eq!(few, names(&folders, open, 64 << 10));
    assert_eq!(folders.list(open, 0, &mut [0; 8]), Err(errno::EINVAL));

    // The names are asked for again from the first.
    std::fs::remove_file(scratch.0.join("shared/word.txt")).unwrap();
    assert_eq!(names(&folders, root, 4096).len(), 1);
}

#[test]
fn fr29_a_path_does_not_leave_the_folder() {
    let scratch = Scratch::new("inside");
    let folders = scratch.folders();
    for path in ["/../secret.txt", "/inner/../../secret.txt", "/./word.txt"] {
        assert_eq!(
            folders.look(0, path.as_bytes()),
            Err(errno::ENOENT),
            "{path}"
        );
    }
    assert_eq!(folders.look(0, b"/\xff"), Err(errno::ENOENT));
    assert_eq!(folders.look(0, b"/word.txt:stream"), Err(errno::ENOENT));
    assert_eq!(folders.look(0, b"/word.txt/more"), not_a_folder());
    assert_eq!(folders.look(0, b"/inner/deep.txt").unwrap().size, 4);

    // A link out of the folder is neither opened nor listed, and one that stays inside is.
    link(&scratch.0, &scratch.0.join("shared").join("out"));
    link(
        &scratch.0.join("shared/inner"),
        &scratch.0.join("shared").join("in"),
    );
    assert_eq!(folders.look(0, b"/out/secret.txt"), Err(errno::EACCES));
    assert_eq!(folders.look(0, b"/out"), Err(errno::EACCES));
    assert_eq!(folders.look(0, b"/in/deep.txt").unwrap().size, 4);
    let (root, _) = folders.open(0, b"/").unwrap();
    let listed: Vec<_> = names(&folders, root, 4096)
        .into_iter()
        .map(|(name, ..)| name)
        .collect();
    assert_eq!(listed, ["in", "inner", "word.txt"]);
}

/// What the host says of a path that goes through a file.
fn not_a_folder() -> Result<dsx_files::folder::About, u32> {
    Err(if cfg!(windows) {
        errno::ENOENT
    } else {
        errno::ENOTDIR
    })
}

#[test]
fn fr29_a_new_file_of_the_same_name_is_another_file() {
    let scratch = Scratch::new("again");
    let folders = scratch.folders();
    let before = folders.look(0, b"/word.txt").unwrap();
    std::fs::write(scratch.0.join("shared/next"), b"new").unwrap();
    std::fs::rename(
        scratch.0.join("shared/next"),
        scratch.0.join("shared/word.txt"),
    )
    .unwrap();
    let after = folders.look(0, b"/word.txt").unwrap();
    assert_ne!((before.id, before.born), (after.id, after.born));
    let (total, free) = folders.space(0).unwrap();
    assert!(total > 0 && free <= total);
}

/// A link to the folder `to`. On Windows a junction, which needs no right of its own.
fn link(to: &Path, at: &Path) {
    #[cfg(windows)]
    {
        // The command takes a `/` for the beginning of an option.
        let [at, to] = [at, to].map(|path| path.components().collect::<PathBuf>());
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([at, to])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(to, at).unwrap();
}
