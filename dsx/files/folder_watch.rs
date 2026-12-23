//! Hears what comes, goes or is replaced in a folder, for a program that would otherwise look
//! there again and again.
//!
//! The host itself says so: nothing here looks on a timer. A name that is made, renamed or
//! removed is heard; what is written into a file that stays is not, so a log that grows beside
//! the watched file wakes nobody. A file that is written whole and put in its place
//! ([`crate::file_write`]) is therefore heard each time, once, when it is complete.
//!
//! A folder that is not there yet is waited for in the nearest one above it that is.

use std::io;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

#[cfg(target_os = "linux")]
#[path = "folder_watch.linux.rs"]
mod host;
#[cfg(target_os = "macos")]
#[path = "folder_watch.macos.rs"]
mod host;
#[cfg(windows)]
#[path = "folder_watch.mingw.rs"]
mod host;

/// What a wait on the folders ended with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    /// A name in one of them came, went or was replaced.
    Change,
    /// One of the folders itself went: it is heard from no more.
    Gone,
    /// The watch is being dropped.
    Stop,
}

/// Follows folders until it is dropped, on a thread that sleeps until something happens there.
/// It may be dropped on that thread too, by what it calls.
pub struct FolderWatch {
    stop: host::Stop,
    thread: Option<JoinHandle<()>>,
}

impl FolderWatch {
    /// Calls `changed` once as the watch begins, so that it reads what is there already, and
    /// then each time something in one of `folders` came, went or was replaced. It is called on
    /// the watch's own thread, and nothing that happens while it runs goes unheard.
    pub fn new(
        folders: Vec<PathBuf>,
        mut changed: impl FnMut() + Send + 'static,
    ) -> io::Result<FolderWatch> {
        let stop = host::Stop::new()?;
        let mut waits = host::Waits::new(&stop)?;
        let mut there = watch_nearest(&mut waits, &folders)?;
        let thread = std::thread::Builder::new()
            .name("folder watch".into())
            .stack_size(256 << 10)
            .spawn(move || loop {
                changed();
                let heard = waits.wait().and_then(|heard| {
                    let moved = heard == Heard::Change && nearest(&folders) != there;
                    if moved || heard == Heard::Gone {
                        there = watch_nearest(&mut waits, &folders)?;
                    }
                    Ok(heard)
                });
                match heard {
                    Ok(Heard::Stop) => return,
                    Ok(_) => {}
                    Err(error) => {
                        eprintln!("files: {} is followed no more: {error}", shown(&folders));
                        return;
                    }
                }
            })?;
        Ok(FolderWatch {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for FolderWatch {
    fn drop(&mut self) {
        self.stop.stop();
        if let Some(thread) = self.thread.take() {
            // What it calls may drop the last hold of its own watch: it ends by itself then.
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

fn shown(folders: &[PathBuf]) -> String {
    let names: Vec<String> = folders.iter().map(|f| f.display().to_string()).collect();
    names.join(", ")
}

/// Each folder, or the nearest one above it that exists.
fn nearest(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = folders
        .iter()
        .filter_map(|folder| folder.ancestors().find(|at| at.is_dir()))
        .map(Path::to_path_buf)
        .collect();
    found.sort();
    found.dedup();
    found
}

/// Watches the nearest folders there are, again when one was made meanwhile.
fn watch_nearest(waits: &mut host::Waits, folders: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    loop {
        let there = nearest(folders);
        if there.is_empty() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let watched = waits.watch(&there);
        if nearest(folders) != there {
            continue;
        }
        return watched.map(|()| there);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Duration;

    /// Longer than any host takes to tell of a change.
    const LONG: Duration = Duration::from_secs(20);

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("dsx-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn replace(path: &Path, text: &str) {
        let new = path.with_extension("new");
        std::fs::write(&new, text).unwrap();
        std::fs::rename(&new, path).unwrap();
    }

    fn follow(folder: PathBuf) -> (FolderWatch, Receiver<()>) {
        let (told, heard) = mpsc::channel();
        let watch = FolderWatch::new(vec![folder], move || {
            let _ = told.send(());
        })
        .unwrap();
        heard.recv_timeout(LONG).expect("the watch did not begin");
        (watch, heard)
    }

    /// Waits for a word after which `right` holds: one replacement is more than one word.
    fn until(heard: &Receiver<()>, right: impl Fn() -> bool) {
        while !right() {
            heard.recv_timeout(LONG).expect("the change was not heard");
        }
    }

    #[test]
    fn nfr3_a_file_put_in_its_place_is_heard_each_time() {
        let folder = folder("replaced");
        let file = folder.join("record.txt");
        let (watch, heard) = follow(folder.clone());
        for text in ["one", "two"] {
            replace(&file, text);
            heard.recv_timeout(LONG).expect("the change was not heard");
            until(&heard, || {
                std::fs::read_to_string(&file).is_ok_and(|now| now == text)
            });
        }
        drop(watch);
        // The thread and what it called are gone with the watch.
        while heard.try_recv().is_ok() {}
        assert_eq!(heard.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn nfr3_a_folder_made_later_is_followed_from_then_on() {
        let base = folder("later");
        let inner = base.join("a").join("b");
        let (_watch, heard) = follow(inner.clone());
        std::fs::create_dir_all(&inner).unwrap();
        until(&heard, || inner.is_dir());
        // The watch may still be going down the folders: it tells of each step after it took
        // it, so whatever is put there meanwhile has a word that follows it.
        let file = inner.join("record.txt");
        for text in ["one", "two"] {
            replace(&file, text);
            heard.recv_timeout(LONG).expect("the change was not heard");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn nfr3_a_watch_dropped_by_what_it_calls_ends() {
        use std::sync::{Arc, Mutex};
        let folder = folder("inside");
        let held: Arc<Mutex<Option<FolderWatch>>> = Arc::default();
        let (told, heard) = mpsc::channel();
        let inside = Arc::clone(&held);
        let watch = FolderWatch::new(vec![folder.clone()], move || {
            let watch = inside.lock().unwrap().take();
            if watch.is_some() {
                drop(watch);
                let _ = told.send(());
            }
        })
        .unwrap();
        *held.lock().unwrap() = Some(watch);
        std::fs::write(folder.join("x"), "x").unwrap();
        heard.recv_timeout(LONG).unwrap();
        assert!(held.lock().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
