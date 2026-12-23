//! What stays of a boot of Android after it ends: how it ended, which the next boot is told as
//! its reason, and what a program that ended wrongly was doing.
//!
//! It is the user's own data, in a folder of theirs beside the disks or the logs. It is small (a
//! dump has the threads and their stacks, and no other memory), only the newest few are kept
//! ([`KEPT`]), and nothing sends it anywhere: it leaves the computer only in the archive the user
//! asks for ([`Records::files`]).
//!
//! Whoever is still there writes it: the service, when the program says that it cannot go on
//! (`dsx_process::crash`) or when its process has ended. A service that went with the computer
//! wrote before that the kernel runs, so the next one knows that it was cut off.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use dsx_process::crash::{Fallen, REPORTS};
use dsx_process::orders::code;

use crate::backup::FileAccess;
use crate::console_log::utc_timestamp;
use crate::diagnostics::HostFile;

/// How many records of the kernel's process are kept, and as many of Android's processes.
pub const KEPT: usize = 3;

/// What a record of the kernel's process begins with, and one of a process of Android's.
const KINDS: [&str; 2] = ["dsa-kernel", "dsa-process"];

/// The file that says how the last boot ended.
const LAST_END: &str = "last-end.txt";

/// The folder of the records in the archive.
const IN_ARCHIVE: &str = "host/crash/";

/// How a boot ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastEnd {
    /// It never did, for whoever wrote it: the computer or the service went first.
    Running,
    PoweredOff,
    /// Android asked to start again.
    Restarted,
    Panicked,
    /// The kernel's own code faulted.
    Faulted,
    /// The service ended it.
    Stopped,
    /// Something of the host ended it: it was killed, or the host's own code in it failed.
    Lost,
}

impl LastEnd {
    const ALL: [(LastEnd, &'static str); 7] = [
        (LastEnd::Running, "running"),
        (LastEnd::PoweredOff, "powered off"),
        (LastEnd::Restarted, "restarted"),
        (LastEnd::Panicked, "the kernel panicked"),
        (LastEnd::Faulted, "the kernel faulted"),
        (LastEnd::Stopped, "stopped by DSA"),
        (LastEnd::Lost, "ended by the host"),
    ];

    /// How a kernel's process ended whose code is `ended`, which the service ended itself or
    /// not.
    pub fn of(ended: &Result<u32, String>, stopped: bool) -> LastEnd {
        let own = |own: u8| *ended == Ok(own.into());
        match () {
            () if own(code::HALTED) => LastEnd::PoweredOff,
            () if own(code::RESTARTED) => LastEnd::Restarted,
            () if own(code::PANICKED) => LastEnd::Panicked,
            () if own(code::FAULTED) => LastEnd::Faulted,
            () if stopped => LastEnd::Stopped,
            () => LastEnd::Lost,
        }
    }

    fn text(self) -> &'static str {
        (LastEnd::ALL.iter().find(|(end, _)| *end == self)).map_or("", |(_, text)| text)
    }

    fn read(text: &str) -> Option<LastEnd> {
        (LastEnd::ALL.iter())
            .find(|(_, known)| *known == text.trim_end())
            .map(|(end, _)| *end)
    }

    /// The reason of the boot after it, in the words a phone's bootloader has for Android
    /// (`ro.boot.bootreason`). Android itself refines one it asked for, from what it wrote down
    /// before.
    pub fn boot_reason(self) -> &'static str {
        match self {
            LastEnd::PoweredOff => "cold",
            LastEnd::Restarted => "reboot",
            LastEnd::Panicked | LastEnd::Faulted => "kernel_panic",
            LastEnd::Running | LastEnd::Stopped | LastEnd::Lost => "hard,hw_reset",
        }
    }
}

/// The records of one user's Android, in a folder of the user's.
#[derive(Clone)]
pub struct Records {
    folder: PathBuf,
    /// Runs work on the user's files with the user's rights, where this process has others.
    as_user: Option<FileAccess>,
}

impl Records {
    /// The records in `folder`, which is made when there is something to keep.
    pub fn new(folder: PathBuf, as_user: Option<FileAccess>) -> Records {
        Records { folder, as_user }
    }

    /// Runs `work` with the user's rights.
    fn with_rights<T>(&self, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let Some(as_user) = &self.as_user else {
            return work();
        };
        let (mut work, mut done) = (Some(work), None);
        as_user(&mut || done = work.take().map(|work| work())).map_err(io::Error::other)?;
        done.unwrap_or_else(|| Err(io::Error::other("nothing ran with the user's rights")))
    }

    /// Writes down how the boot is now. What could not be written is said in the log: a full
    /// disk stops no Android.
    pub fn write_end(&self, end: LastEnd) {
        let written = self.with_rights(|| {
            fs::create_dir_all(&self.folder)?;
            fs::write(self.folder.join(LAST_END), format!("{}\n", end.text()))
        });
        if let Err(why) = written {
            self.not_kept("how Android ended", &why);
        }
    }

    /// How the last boot ended, when one did here.
    pub fn last_end(&self) -> Option<LastEnd> {
        let text = self.with_rights(|| fs::read_to_string(self.folder.join(LAST_END)));
        LastEnd::read(&text.ok()?)
    }

    /// The bootconfig line that tells the next boot why the last one ended: none before the
    /// first.
    pub fn bootconfig(&self) -> String {
        self.last_end().map_or_else(String::new, |end| {
            format!("androidboot.bootreason = \"{}\"\n", end.boot_reason())
        })
    }

    /// Keeps what `write` writes of the program that fell, and lets go of the oldest record of
    /// its kind.
    pub fn keep(&self, fallen: &Fallen, ending: &str, write: impl FnOnce(&File) -> io::Result<()>) {
        let kind = KINDS[usize::from(!fallen.kernel)];
        // A file name of every host's: no colons.
        let time = utc_timestamp(SystemTime::now()).replace([':', '-'], "");
        let made = self.with_rights(|| {
            fs::create_dir_all(&self.folder)?;
            // Two of Android's processes may fall within one second.
            (0..)
                .map(|number| {
                    let name = match number {
                        0 => format!("{kind}-{time}.{ending}"),
                        _ => format!("{kind}-{time}-{number}.{ending}"),
                    };
                    self.folder.join(name)
                })
                .map(|path| {
                    let new = OpenOptions::new().write(true).create_new(true).open(&path);
                    new.map(|file| (path, file))
                })
                .find(
                    |made| !matches!(made, Err(why) if why.kind() == io::ErrorKind::AlreadyExists),
                )
                .unwrap_or_else(|| Err(io::ErrorKind::AlreadyExists.into()))
        });
        let (path, file) = match made {
            Ok(made) => made,
            Err(why) => return self.not_kept(kind, &why),
        };
        match write(&file) {
            Ok(()) => eprintln!("what {kind} was doing is kept in {}", path.display()),
            Err(why) => {
                self.not_kept(kind, &why);
                drop(file);
                let _ = self.with_rights(|| fs::remove_file(&path));
            }
        }
        let _ = self.with_rights(|| {
            let mut kept = names(&self.folder, |name| name.starts_with(kind));
            kept.truncate(kept.len().saturating_sub(KEPT));
            kept.iter()
                .try_for_each(|name| fs::remove_file(self.folder.join(name)))
        });
    }

    fn not_kept(&self, what: &str, why: &io::Error) {
        eprintln!(
            "{what} could not be kept in {}: {why}",
            self.folder.display()
        );
    }

    /// The records for the archive the user asks for.
    pub fn files(&self) -> Vec<HostFile> {
        let found = self.with_rights(|| {
            Ok(names(&self.folder, |name| {
                name == LAST_END || KINDS.iter().any(|kind| name.starts_with(kind))
            }))
        });
        (found.unwrap_or_default().iter())
            .map(|name| in_archive(&self.folder, name))
            .collect()
    }
}

/// The reports of our programs that the system itself keeps for the user whose home is `home`,
/// where it makes them, for the archive: the newest of each kind, as many as DSA would keep.
pub fn system_reports(home: &Path) -> Vec<HostFile> {
    match REPORTS {
        Some(folder) => newest(&home.join(folder)),
        None => Vec::new(),
    }
}

fn newest(folder: &Path) -> Vec<HostFile> {
    KINDS
        .iter()
        .flat_map(|kind| {
            let mut reports = names(folder, |name| name.starts_with(kind));
            reports.drain(..reports.len().saturating_sub(KEPT));
            reports
        })
        .map(|name| in_archive(folder, &name))
        .collect()
}

/// Whether the file called `name` in the archive is one of the records, which is no log to look
/// for lines in.
pub fn is_record(name: &str) -> bool {
    name.starts_with(IN_ARCHIVE)
}

fn in_archive(folder: &Path, name: &str) -> HostFile {
    HostFile {
        name: format!("{IN_ARCHIVE}{name}"),
        path: folder.join(name),
        only_user: None,
    }
}

/// The names of the plain files in `folder` that `wanted` takes, oldest first: each begins with
/// its kind and the time.
fn names(folder: &Path, wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        // Not through a link.
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| wanted(name))
        .collect();
    names.sort();
    names
}

/// A random word for one start ([`dsx_process::crash::Watch`]).
pub(crate) fn word() -> Result<[u8; dsx_process::crash::WORD], String> {
    let mut word = [0; dsx_process::crash::WORD];
    getrandom::getrandom(&mut word).map_err(|why| format!("no random numbers: {why}"))?;
    Ok(word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    /// Runs work with another account's rights and counts how often.
    fn counting(count: Arc<AtomicU32>) -> FileAccess {
        Arc::new(move |work: &mut dyn FnMut()| {
            count.fetch_add(1, Ordering::Relaxed);
            work();
            Ok(())
        })
    }

    /// A folder of a test's own, which goes with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Folder {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("dsa-crash-record-{}-{number}", std::process::id());
            Folder(std::env::temp_dir().join(name))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fallen(kernel: bool) -> Fallen {
        Fallen {
            kernel,
            process: 5,
            thread: 6,
            code: 3,
            exception: 0,
            stack: 0,
        }
    }

    #[test]
    fn fr21_the_next_boot_is_told_why_the_last_one_ended() {
        let folder = Folder::new();
        let records = Records::new(folder.0.join("crash"), None);
        assert_eq!(
            records.bootconfig(),
            "",
            "nothing ended before the first boot"
        );
        for (ended, stopped, reason) in [
            (Ok(code::HALTED.into()), true, "cold"),
            (Ok(code::RESTARTED.into()), true, "reboot"),
            (Ok(code::PANICKED.into()), true, "kernel_panic"),
            (Ok(code::FAULTED.into()), false, "kernel_panic"),
            (Ok(code::HOST_REFUSED.into()), false, "hard,hw_reset"),
            (Ok(1), true, "hard,hw_reset"),
            (Ok(137), false, "hard,hw_reset"),
            (Err("no such process".to_owned()), false, "hard,hw_reset"),
        ] {
            records.write_end(LastEnd::of(&ended, stopped));
            let line = format!("androidboot.bootreason = \"{reason}\"\n");
            assert_eq!(records.bootconfig(), line, "{ended:?}");
        }
        // The computer lost its power: nobody wrote the end.
        records.write_end(LastEnd::Running);
        assert!(records.bootconfig().contains("hard"));
        for (end, text) in LastEnd::ALL {
            assert_eq!(LastEnd::read(text), Some(end));
        }
    }

    #[test]
    fn fr21_only_the_newest_records_of_each_kind_stay_and_all_go_in_the_archive() {
        let folder = Folder::new();
        fs::create_dir_all(&folder.0).unwrap();
        // Of days before, and a file of someone else's.
        for name in ["dsa-kernel-20260101T000000Z.dmp", "notes.txt"] {
            fs::write(folder.0.join(name), "old").unwrap();
        }
        let asked = Arc::new(AtomicU32::new(0));
        let records = Records::new(folder.0.clone(), Some(counting(asked.clone())));
        for number in 0..=KEPT {
            records.keep(&fallen(true), "dmp", |mut file| write!(file, "{number}"));
        }
        records.keep(&fallen(false), "dmp", |mut file| file.write_all(b"p"));
        records.write_end(LastEnd::Faulted);
        assert!(asked.load(Ordering::Relaxed) > 0, "with the user's rights");
        let files = records.files();
        let count = |kind: &str| {
            let start = format!("host/crash/{kind}");
            (files.iter().filter(|file| file.name.starts_with(&start))).count()
        };
        assert_eq!(count("dsa-kernel"), KEPT);
        assert_eq!(count("dsa-process"), 1);
        assert_eq!(count("last-end.txt"), 1);
        assert_eq!(files.len(), KEPT + 2, "{files:?}");
        assert!(files.iter().all(|file| is_record(&file.name)));
        assert!(!folder.0.join("dsa-kernel-20260101T000000Z.dmp").exists());
        assert!(folder.0.join("notes.txt").exists());
    }

    #[test]
    fn fr21_the_systems_own_reports_of_our_programs_go_in_the_archive_and_no_others() {
        let folder = Folder::new();
        fs::create_dir_all(&folder.0).unwrap();
        for day in 1..=5 {
            for program in ["dsa-kernel", "Safari"] {
                let name = format!("{program}-2026-12-0{day}-120000.ips");
                fs::write(folder.0.join(name), "a report").unwrap();
            }
        }
        let names: Vec<String> = newest(&folder.0)
            .into_iter()
            .map(|file| file.name)
            .collect();
        let expected =
            [3, 4, 5].map(|day| format!("host/crash/dsa-kernel-2026-12-0{day}-120000.ips"));
        assert_eq!(names, expected);
    }

    #[test]
    fn fr21_a_dump_that_fails_leaves_no_file_behind() {
        let folder = Folder::new();
        let records = Records::new(folder.0.clone(), None);
        records.keep(
            &fallen(true),
            "dmp",
            |_| Err(io::ErrorKind::NotFound.into()),
        );
        assert_eq!(records.files(), []);
    }
}
