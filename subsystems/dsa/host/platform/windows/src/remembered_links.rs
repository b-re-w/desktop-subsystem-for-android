//! What the shortcut files of the user's say, remembered between starts of the window manager.
//!
//! The window manager looks at its apps' shortcuts and at every taskbar pin each time the list of apps comes.
//! Only the shell can read such a file, and its first one brings a dozen of the shell's libraries, which stay
//! for as long as the program runs. Almost always nothing changed since the last start, so what a file said is
//! kept in a note with the hash of the file's bytes, and holds for a file of the same bytes, whoever wrote it
//! and whenever. Any other goes to the shell as before, and so does every file when the note is not there,
//! cannot be read, or is of another version.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::start_menu::{Shortcut, Shortcuts};

/// What the note is of. It goes up when a [`Shortcut`] is read from a file in another way or has another
/// field, as what is remembered is then not what the shell would say.
const VERSION: u32 = 1;

/// The note's text.
#[derive(Serialize, Deserialize)]
struct Note {
    version: u32,
    files: Vec<Remembered>,
}

/// A file as it was when it was read, and what it said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Remembered {
    path: PathBuf,
    /// The SHA-256 of its bytes.
    sha256: String,
    shortcut: Shortcut,
}

/// The shortcuts of `from`, with those remembered in a note.
pub struct RememberedLinks<'a> {
    from: &'a dyn Shortcuts,
    note: Option<PathBuf>,
    /// What the note said, and what was read or written since.
    known: RefCell<BTreeMap<PathBuf, Remembered>>,
    /// Those that were asked for: the note keeps no other.
    asked: RefCell<BTreeMap<PathBuf, Remembered>>,
}

impl<'a> RememberedLinks<'a> {
    /// With the note at `note`; `None` remembers nothing.
    pub fn open(from: &'a dyn Shortcuts, note: Option<PathBuf>) -> Self {
        let known = (note.as_ref())
            .and_then(|note| std::fs::read_to_string(note).ok())
            .and_then(|text| serde_json::from_str::<Note>(&text).ok())
            .filter(|note| note.version == VERSION)
            .map_or_else(Vec::new, |note| note.files);
        Self {
            from,
            note,
            known: RefCell::new(
                known
                    .into_iter()
                    .map(|one| (one.path.clone(), one))
                    .collect(),
            ),
            asked: RefCell::default(),
        }
    }

    /// Writes the note, when what was asked for is not what it says.
    pub fn save(self) -> Result<(), String> {
        let (known, asked) = (self.known.into_inner(), self.asked.into_inner());
        let Some(note) = self.note.filter(|_| known != asked) else {
            return Ok(());
        };
        let fail = |e: std::io::Error| format!("could not write {}: {e}", note.display());
        if let Some(folder) = note.parent() {
            std::fs::create_dir_all(folder).map_err(fail)?;
        }
        let text = serde_json::to_string(&Note {
            version: VERSION,
            files: asked.into_values().collect(),
        })
        .map_err(|e| e.to_string())?;
        let fresh = note.with_extension("json.new");
        std::fs::write(&fresh, text)
            .and_then(|()| std::fs::rename(&fresh, &note))
            .map_err(fail)
    }

    fn remember(&self, path: &Path, sha256: String, shortcut: &Shortcut) {
        let one = Remembered {
            path: path.to_path_buf(),
            sha256,
            shortcut: shortcut.clone(),
        };
        self.asked.borrow_mut().insert(one.path.clone(), one);
    }
}

/// The hash of the bytes of the file at `path`: some two thousand of them, for a shortcut.
fn hash(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(dsa_host_core::hex::encode(&Sha256::digest(bytes)))
}

impl Shortcuts for RememberedLinks<'_> {
    fn write(&self, path: &Path, shortcut: &Shortcut) -> Result<(), String> {
        self.asked.borrow_mut().remove(path);
        self.from.write(path, shortcut)
    }

    fn read(&self, path: &Path) -> Result<Shortcut, String> {
        // Before it is read: a change that comes meanwhile is seen the next time.
        let now = hash(path);
        let known = |all: &RefCell<BTreeMap<PathBuf, Remembered>>| {
            let all = all.borrow();
            let one = all.get(path)?;
            (now.as_ref() == Some(&one.sha256)).then(|| one.shortcut.clone())
        };
        let shortcut = match known(&self.asked).or_else(|| known(&self.known)) {
            Some(shortcut) => shortcut,
            None => self.from.read(path)?,
        };
        if let Some(now) = now {
            self.remember(path, now, &shortcut);
        }
        Ok(shortcut)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Files that hold their program's name, and how often one was read.
    #[derive(Default)]
    struct Files(Cell<u32>);

    fn shortcut(target: &str) -> Shortcut {
        Shortcut {
            target: target.into(),
            arguments: String::new(),
            icon: (target.into(), 0),
            working_dir: PathBuf::new(),
            description: String::new(),
            app_user_model_id: String::new(),
        }
    }

    impl Shortcuts for Files {
        fn write(&self, path: &Path, shortcut: &Shortcut) -> Result<(), String> {
            std::fs::write(path, shortcut.target.to_str().unwrap()).map_err(|e| e.to_string())
        }

        fn read(&self, path: &Path) -> Result<Shortcut, String> {
            self.0.set(self.0.get() + 1);
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            Ok(shortcut(&text))
        }
    }

    #[test]
    fn nfr1_a_shortcut_goes_to_the_shell_only_when_its_file_changed() {
        let folder = std::env::temp_dir().join(format!("dsa-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (note, one, two) = (
            folder.join("note.json"),
            folder.join("one.lnk"),
            folder.join("two.lnk"),
        );
        let files = Files::default();
        files.write(&one, &shortcut("a.exe")).unwrap();
        files.write(&two, &shortcut("b.exe")).unwrap();
        // How many files a start reads, and what `one` says then.
        let start = |paths: &[&Path]| {
            let before = files.0.get();
            let links = RememberedLinks::open(&files, Some(note.clone()));
            let said: Vec<_> = paths.iter().map(|path| links.read(path)).collect();
            links.save().unwrap();
            (
                files.0.get() - before,
                said[0].clone().map(|one| one.target),
            )
        };
        assert_eq!(start(&[&one, &two, &one]), (2, Ok("a.exe".into())));
        assert_eq!(start(&[&one, &two]), (0, Ok("a.exe".into())));

        // Another program of the same length, by a tool that puts back the time it was written.
        let written = std::fs::metadata(&one).unwrap().modified().unwrap();
        files.write(&one, &shortcut("c.exe")).unwrap();
        let file = std::fs::File::options().write(true).open(&one).unwrap();
        file.set_modified(written).unwrap();
        drop(file);
        assert_eq!(start(&[&one, &two]), (1, Ok("c.exe".into())));

        // A note that is damaged, of another version or of the form before it is as good as none, and is
        // written anew.
        let good = std::fs::read_to_string(&note).unwrap();
        let newer = good.replacen("\"version\":1", "\"version\":2", 1);
        assert_ne!(good, newer);
        for bad in [&good[..good.len() / 2], "", "[]", &newer] {
            std::fs::write(&note, bad).unwrap();
            assert_eq!(start(&[&one, &two]), (2, Ok("c.exe".into())), "{bad:?}");
            assert_eq!(start(&[&one, &two]), (0, Ok("c.exe".into())));
        }

        // One that nobody asks for any more is not kept, and one that is gone is an error.
        assert_eq!(start(&[&one]), (0, Ok("c.exe".into())));
        assert_eq!(start(&[&two]), (1, Ok("b.exe".into())));
        std::fs::remove_file(&two).unwrap();
        assert!(start(&[&two]).1.is_err());

        // One that is written is read again, as the shell may say it in other words.
        let links = RememberedLinks::open(&files, Some(note.clone()));
        links.write(&one, &shortcut("d.exe")).unwrap();
        assert_eq!(links.read(&one).unwrap(), shortcut("d.exe"));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
