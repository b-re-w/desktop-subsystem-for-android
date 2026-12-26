//! What stays of a boot of Android after it ends: how it ended, which the next boot is told as
//! its reason, what a program that ended wrongly was doing, and the last lines of Android's log.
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
use dsx_process::last_lines::{LastLines, ROOM};
use dsx_process::orders::code;

use crate::backup::FileAccess;
use crate::console_log::utc_timestamp;
use crate::console_record::ConsoleFile;
use crate::diagnostics::HostFile;
use crate::pmsg::{newest, text};

/// How many records of the kernel's process are kept, as many of Android's processes, and the last
/// lines of as many boots.
pub const KEPT: usize = 3;

/// What a record of the kernel's process begins with, and one of a process of Android's.
const KINDS: [&str; 2] = ["dsa-kernel", "dsa-process"];

/// What the last lines of a boot begin with.
const LINES: &str = "android-last-lines";

/// The file the last lines of the boot that runs go in (`dsx_process::last_lines`), which no
/// archive has: [`LINES`] are made of it.
const RING: &str = "last-lines.ring";

/// The most of the console the next boot finds, of the room it shares with Android's log.
const CONSOLE: usize = 16 << 10;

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
    /// The records in `folder`, which is made when there is something to keep, unless the host made
    /// it before with rights of its own.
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
        let time = file_time();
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
        let _ = self.with_rights(|| self.let_go(kind));
    }

    /// Removes the oldest records that begin with `kind`.
    fn let_go(&self, kind: &str) -> io::Result<()> {
        let mut kept = names(&self.folder, |name| name.starts_with(kind));
        kept.truncate(kept.len().saturating_sub(KEPT));
        kept.iter()
            .try_for_each(|name| fs::remove_file(self.folder.join(name)))
    }

    /// Where the last lines of the boot that runs are.
    pub fn ring(&self) -> PathBuf {
        self.folder.join(RING)
    }

    /// Makes the file for the last lines of the boot that starts, in which it finds those of the
    /// one before, and the end of its console, which the log `console` still has. The lines of a
    /// boot whose end nobody saw are kept first.
    pub fn begin_lines(&self, console: &ConsoleFile) -> io::Result<LastLines> {
        let lines = LastLines::new(self.with_rights(|| {
            fs::create_dir_all(&self.folder)?;
            let mut open = OpenOptions::new();
            open.read(true).write(true).create(true).truncate(false);
            open.open(self.ring())
        })?);
        if self.last_end() == Some(LastEnd::Running) {
            self.keep_lines(&lines);
        }
        let console = self
            .with_rights(|| end_of(console, CONSOLE))
            .unwrap_or_default();
        let programs = lines.for_next()?;
        lines.begin(&console, newest(&programs, ROOM - console.len()))?;
        Ok(lines)
    }

    /// Writes down the last lines of the boot that ended, for a person.
    pub fn keep_lines(&self, lines: &LastLines) {
        let kept = lines.left().and_then(|left| {
            let text = left.map_or_else(String::new, |left| text(&left));
            if text.is_empty() {
                return Ok(());
            }
            let name = format!("{LINES}-{}.log", file_time());
            self.with_rights(|| {
                fs::write(self.folder.join(name), text)?;
                self.let_go(LINES)
            })
        });
        if let Err(why) = kept {
            self.not_kept("the end of Android's log", &why);
        }
    }

    fn not_kept(&self, what: &str, why: &io::Error) {
        eprintln!(
            "{what} could not be kept in {}: {why}",
            self.folder.display()
        );
    }

    /// The records for the archive the user asks for, opened with the user's rights.
    pub fn files(&self) -> Vec<HostFile> {
        self.with_rights(|| Ok(self.files_opened_by(|name, path| HostFile::open(name, path, None))))
            .unwrap_or_default()
    }

    /// [`Records::files`] for a host with its own way to open a user's file: `open` gets each
    /// one's name in the archive and where it is.
    pub fn files_opened_by(&self, open: impl Fn(String, &Path) -> HostFile) -> Vec<HostFile> {
        let found = names(&self.folder, |name| {
            name == LAST_END
                || name.starts_with(LINES)
                || KINDS.iter().any(|kind| name.starts_with(kind))
        });
        (found.iter())
            .map(|name| open(format!("{IN_ARCHIVE}{name}"), &self.folder.join(name)))
            .collect()
    }
}

/// The reports of our programs that the system itself keeps for the user whose home is `home`,
/// where it makes them, for the archive: the newest of each kind, as many as DSA would keep.
pub fn system_reports(home: &Path) -> Vec<HostFile> {
    match REPORTS {
        Some(folder) => newest_of(&home.join(folder)),
        None => Vec::new(),
    }
}

fn newest_of(folder: &Path) -> Vec<HostFile> {
    KINDS
        .iter()
        .flat_map(|kind| {
            let mut reports = names(folder, |name| name.starts_with(kind));
            reports.drain(..reports.len().saturating_sub(KEPT));
            reports
        })
        .map(|name| HostFile::open(format!("{IN_ARCHIVE}{name}"), &folder.join(&name), None))
        .collect()
}

/// The time now for a file's name, which has no colons on every host.
fn file_time() -> String {
    utc_timestamp(SystemTime::now()).replace([':', '-'], "")
}

/// The last whole lines of the log `console`, in at most `room` bytes.
fn end_of(console: &ConsoleFile, room: usize) -> io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = console.read().map_err(io::Error::other)?;
    let from = file.metadata()?.len().saturating_sub(room as u64);
    file.seek(SeekFrom::Start(from))?;
    let mut end = Vec::with_capacity(room);
    file.take(room as u64).read_to_end(&mut end)?;
    if from > 0 {
        let whole = end.iter().position(|&byte| byte == b'\n');
        end.drain(..whole.map_or(0, |at| at + 1));
    }
    Ok(end)
}

/// Whether the file called `name` in the archive is one of the records, which is no log to look
/// for lines in.
pub fn is_record(name: &str) -> bool {
    name.starts_with(IN_ARCHIVE)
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
        let names: Vec<String> = newest_of(&folder.0)
            .into_iter()
            .map(|file| file.name)
            .collect();
        let expected =
            [3, 4, 5].map(|day| format!("host/crash/dsa-kernel-2026-12-0{day}-120000.ips"));
        assert_eq!(names, expected);
    }

    /// Writes `text` as Android's programs do through the kernel.
    fn android_writes(records: &Records, text: &[u8]) {
        use std::io::{Seek, SeekFrom};
        let mut ring = OpenOptions::new().write(true).open(records.ring()).unwrap();
        ring.write_all(&(text.len() as u64).to_ne_bytes()).unwrap();
        ring.seek(SeekFrom::Start(16)).unwrap();
        ring.write_all(text).unwrap();
    }

    /// What the next kernel finds: the two lengths, and the text.
    fn found(records: &Records) -> (usize, usize, Vec<u8>) {
        let ring = fs::read(records.ring()).unwrap();
        let word = |at: usize| u32::from_ne_bytes(ring[at..at + 4].try_into().unwrap()) as usize;
        (word(8), word(12), ring[16..].to_vec())
    }

    #[test]
    fn fr21_androids_last_lines_outlive_every_end_and_the_next_boot_finds_them() {
        // One line of liblog's in the main log.
        let mut line = b"l\0\0\0\0\x01\0\0\x01\0\0\0\0\0\0\0\0\0\x04Tag\0last words\0".to_vec();
        line[1] = line.len() as u8;
        let folder = Folder::new();
        fs::create_dir_all(&folder.0).unwrap();
        let log = ConsoleFile {
            path: folder.0.join("android.log"),
            user_folder: Some(folder.0.clone()),
        };
        let console = &log.path;
        let records = Records::new(folder.0.join("crash"), None);
        let kept = || {
            let files = records.files();
            let logs: Vec<String> = (files.iter())
                .filter(|file| file.name.contains(LINES))
                .map(|file| io::read_to_string(file.file.as_ref().unwrap()).unwrap())
                .collect();
            logs
        };
        // The first boot finds nothing, and its end is seen.
        let lines = records.begin_lines(&log).unwrap();
        assert_eq!(found(&records).0, 0);
        records.write_end(LastEnd::Running);
        android_writes(&records, &line);
        records.write_end(LastEnd::Lost);
        records.keep_lines(&lines);
        assert_eq!(kept().len(), 1);
        assert!(kept()[0].ends_with(" I Tag: last words\n"), "{:?}", kept());
        // The second finds them, and is cut off with the service.
        fs::write(console, vec![b'x'; CONSOLE]).unwrap();
        let mut written = OpenOptions::new().append(true).open(console).unwrap();
        written.write_all(b"\nKernel panic\n").unwrap();
        drop(lines);
        drop(records.begin_lines(&log).unwrap());
        let (console_length, length, text) = found(&records);
        assert_eq!(&text[..console_length], b"Kernel panic\n");
        assert_eq!(text[console_length..console_length + length], line);
        assert_eq!(kept().len(), 1, "a boot whose end was seen is kept once");
        records.write_end(LastEnd::Running);
        android_writes(&records, &[&line[..], &line].concat());
        // The third keeps what nobody did, also when both are of one second.
        let first = records.files()[0].name.replace(IN_ARCHIVE, "");
        fs::remove_file(folder.0.join("crash").join(first)).unwrap();
        drop(records.begin_lines(&log).unwrap());
        assert_eq!(kept().len(), 1);
        assert_eq!(kept()[0].lines().count(), 2);
        assert!((records.files().iter()).all(|file| !file.name.contains(RING)));
    }

    /// The guest reads what it finds there, so a link in the log's place would show it a file its
    /// user may not read.
    #[test]
    fn fr2_fr21_the_next_boot_finds_nothing_of_what_a_link_in_the_logs_place_leads_to() {
        let folder = Folder::new();
        fs::create_dir_all(&folder.0).unwrap();
        let log = ConsoleFile {
            path: folder.0.join("android.log"),
            user_folder: Some(folder.0.clone()),
        };
        let other = folder.0.join("other");
        fs::write(&other, "not the log\n").unwrap();
        fs::hard_link(&other, &log.path).unwrap();
        let records = Records::new(folder.0.join("crash"), None);
        drop(records.begin_lines(&log).unwrap());
        assert_eq!(found(&records).0, 0);
        // Under its only name it is the log.
        fs::remove_file(&other).unwrap();
        drop(records.begin_lines(&log).unwrap());
        assert_eq!(found(&records).0, "not the log\n".len());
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
        assert!(records.files().is_empty());
    }
}
