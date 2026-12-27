//! The guest's console as one log file per user, on every host.
//!
//! Everything the guest kernel and Android's init print on the console is appended to the
//! user's console log, each boot after a header line ([`crate::console_log::boot_header`]). The
//! last lines of the current boot are also kept in memory, so a start that fails can show them
//! to the user at once.
//!
//! The file is bounded: a boot that finds it over [`ROTATE_AT_BYTES`] first renames it to
//! `<name>.1`, replacing the copy before, so at most two boots' worth of a noisy guest are
//! kept. One boot writes at most [`BOOT_LIMIT_BYTES`] to it: past that the file says the rest
//! is not kept, and only the last lines stay in memory. The console carries the kernel's early
//! boot and a panic; Android's log is read on demand, never kept here.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::boot_signs::BootSigns;
use crate::console_log::{old_copy_path, rotate_if_large};
use dsx_files::plain_file;

/// A log over this size at the start of a boot is moved aside to `<name>.1`.
pub const ROTATE_AT_BYTES: u64 = 4 * 1024 * 1024;
/// The most bytes of console output one boot writes to the log.
pub const BOOT_LIMIT_BYTES: u64 = 64 * 1024 * 1024;
/// How many of the last non-empty console lines a failed start reports.
pub const TAIL_LINES: usize = 20;
/// Longer console lines are cut to this many characters in the report (not in the file).
const MAX_LINE_CHARS: usize = 300;
/// A "line" that never ends is kept in pieces of this size, so memory stays bounded.
const MAX_PARTIAL_BYTES: usize = 4096;
/// One console line as it is shown to a person: UTF-8 (invalid bytes replaced), without
/// terminal escape sequences or other control characters, trimmed, and cut to a length a
/// status message can carry.
pub fn clean_line(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut clean = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI sequences (colours, cursor moves) end at a byte in '@'..='~'.
            if chars.peek() == Some(&'[') {
                chars.next();
                for end in chars.by_ref() {
                    if ('@'..='~').contains(&end) {
                        break;
                    }
                }
            }
            continue;
        }
        if c == '\t' {
            clean.push(' ');
        } else if !c.is_control() {
            clean.push(c);
        }
    }
    let clean = clean.trim();
    if clean.chars().count() > MAX_LINE_CHARS {
        let cut: String = clean.chars().take(MAX_LINE_CHARS).collect();
        format!("{cut}...")
    } else {
        clean.to_string()
    }
}

/// The last non-empty lines of a byte stream that arrives in pieces of any size.
#[derive(Debug, Clone)]
pub struct ConsoleTail {
    lines: VecDeque<String>,
    partial: Vec<u8>,
    keep: usize,
    signs: BootSigns,
}

impl ConsoleTail {
    /// Keeps the last `keep` non-empty lines.
    pub fn new(keep: usize) -> ConsoleTail {
        ConsoleTail {
            lines: VecDeque::with_capacity(keep),
            partial: Vec::new(),
            keep,
            signs: BootSigns::default(),
        }
    }

    fn finish_line(&mut self) {
        // Before the line is cut to a length a report can carry.
        self.signs
            .read_line(&String::from_utf8_lossy(&self.partial));
        let line = clean_line(&self.partial);
        self.partial.clear();
        if line.is_empty() || self.keep == 0 {
            return;
        }
        if self.lines.len() == self.keep {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    /// Adds the next piece of the stream.
    pub fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte == b'\n' {
                self.finish_line();
            } else {
                self.partial.push(byte);
                if self.partial.len() >= MAX_PARTIAL_BYTES {
                    self.finish_line();
                }
            }
        }
    }

    /// What the finished lines have shown.
    pub fn signs(&self) -> &BootSigns {
        &self.signs
    }

    /// The last non-empty lines, oldest first, including a last line that has not ended.
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.lines.iter().cloned().collect();
        let partial = clean_line(&self.partial);
        if !partial.is_empty() && self.keep > 0 {
            if lines.len() == self.keep {
                lines.remove(0);
            }
            lines.push(partial);
        }
        lines
    }
}

/// The file a user's console is kept in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleFile {
    pub path: PathBuf,
    /// The folder on the way to it that the user can change, when the host writes the file with
    /// more rights than theirs: no folder from there on may be a link. `None` when no folder on
    /// the way is the user's, or the host writes with the user's own rights.
    pub user_folder: Option<PathBuf>,
}

impl ConsoleFile {
    /// Makes the file's folder, and refuses the file and its older copy when either is a link or
    /// has another name on the disk: writing it would write what the link leads to. The user's
    /// folders stay as they are for as long as the answer is kept, where the host can see to it.
    fn guard(&self) -> Result<Option<plain_file::Folders>, String> {
        let folder = (self.path.parent()).filter(|folder| !folder.as_os_str().is_empty());
        let mut folders = None;
        match (&self.user_folder, folder) {
            (Some(root), Some(folder)) => folders = Some(plain_file::folders(root, folder)?),
            (None, Some(folder)) => std::fs::create_dir_all(folder)
                .map_err(|why| format!("making {}: {why}", folder.display()))?,
            (_, None) => {}
        }
        plain_file::check(&self.path)?;
        plain_file::check(&old_copy_path(&self.path))?;
        Ok(folders)
    }

    /// Opens the file to read what the boots before left, guarded as for writing.
    pub fn read(&self) -> Result<File, String> {
        let _folders = self.guard()?;
        plain_file::read(&self.path)
    }

    /// Opens the file for a boot that `header` begins, moving a large one aside first.
    fn open(&self, header: &str) -> Result<File, String> {
        let _folders = self.guard()?;
        rotate_if_large(&self.path, ROTATE_AT_BYTES).map_err(|why| why.to_string())?;
        let mut file = plain_file::append(&self.path)?;
        // A boot that ended in the middle of a line still starts the header on its own.
        let ends_open =
            file.metadata().is_ok_and(|it| it.len() > 0) && !last_byte_is_newline(&self.path);
        let begins = if ends_open { "\n" } else { "" };
        file.write_all(format!("{begins}{header}").as_bytes())
            .map_err(|why| why.to_string())?;
        Ok(file)
    }
}

/// One boot's console: appended to the log file, and its last lines kept in memory.
///
/// Writing is best effort. A log that cannot be opened or written is reported once, in
/// [`write_error`](Self::write_error) and in the failure report, and the console's last
/// lines are still kept, so a full disk or a locked file never stops a boot or the service.
#[derive(Debug)]
pub struct ConsoleLog {
    path: PathBuf,
    file: Option<File>,
    tail: ConsoleTail,
    write_error: Option<String>,
    /// The console bytes this boot has written to the file.
    written: u64,
    /// The most this boot writes.
    limit: u64,
}

impl ConsoleLog {
    /// Starts a boot in the log `kept`: moves a large log aside, then appends `header`. A
    /// link in the log's place is not followed, and this boot's console is then not in the log.
    pub fn begin_boot(kept: &ConsoleFile, header: &str) -> ConsoleLog {
        Self::begin_boot_with_limit(kept, header, BOOT_LIMIT_BYTES)
    }

    /// [`begin_boot`](Self::begin_boot) writing at most `limit` bytes of this boot's console.
    pub fn begin_boot_with_limit(kept: &ConsoleFile, header: &str, limit: u64) -> ConsoleLog {
        let mut log = ConsoleLog {
            path: kept.path.clone(),
            file: None,
            tail: ConsoleTail::new(TAIL_LINES),
            write_error: None,
            written: 0,
            limit,
        };
        match kept.open(header) {
            Ok(file) => log.file = Some(file),
            Err(why) => log.fail(&why),
        }
        log
    }

    fn fail(&mut self, error: &dyn std::fmt::Display) {
        self.file = None;
        if self.write_error.is_none() {
            let why = format!(
                "the console log {} cannot be written: {error}",
                self.path.display()
            );
            eprintln!("{why}");
            self.write_error = Some(why);
        }
    }

    /// Whether the guest has printed anything on this boot's console: its kernel ran.
    pub fn guest_printed(&self) -> bool {
        self.written > 0
    }

    /// Records the next piece of console output.
    pub fn record(&mut self, bytes: &[u8]) {
        self.tail.push(bytes);
        if self.written >= self.limit {
            return;
        }
        let room = (self.limit - self.written).min(bytes.len() as u64) as usize;
        self.written += room as u64;
        let full = self.written >= self.limit;
        if let Some(file) = self.file.as_mut() {
            let mut written = file.write_all(&bytes[..room]);
            if written.is_ok() && full {
                written = file.write_all(
                    format!(
                        "\n==== the rest of this boot's console is not kept: it passed {} MiB. \
                         Android's log is read with `dsa logcat`.\n",
                        self.limit / (1024 * 1024)
                    )
                    .as_bytes(),
                );
            }
            if let Err(error) = written {
                self.fail(&error);
            }
        }
    }

    /// Adds a line of the host's own to the log (not to the console's tail), such as why
    /// the console ended.
    pub fn note(&mut self, text: &str) {
        if let Some(file) = self.file.as_mut() {
            if let Err(error) = file.write_all(format!("\n==== {text}\n").as_bytes()) {
                self.fail(&error);
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The last non-empty console lines of this boot, oldest first.
    pub fn tail(&self) -> Vec<String> {
        self.tail.lines()
    }

    /// What this boot's console has shown about why it is late.
    pub fn signs(&self) -> BootSigns {
        self.tail.signs().clone()
    }

    /// Why the log file could not be written, if it could not.
    pub fn write_error(&self) -> Option<&str> {
        self.write_error.as_deref()
    }

    /// What a failed start tells the user about this boot: its last console lines and where
    /// the rest is.
    pub fn failure_report(&self) -> String {
        failure_report(&self.path, &self.tail(), self.write_error())
    }
}

fn last_byte_is_newline(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = File::open(path) else {
        return true;
    };
    let mut byte = [0u8; 1];
    file.seek(SeekFrom::End(-1)).is_err() || file.read_exact(&mut byte).is_err() || byte[0] == b'\n'
}

/// The text a failed start reports about the guest's console: the last lines, one per
/// line and indented, after a line that says where the whole boot is kept.
pub fn failure_report(log_path: &Path, tail: &[String], write_error: Option<&str>) -> String {
    let mut report = if tail.is_empty() {
        format!(
            "The Android console printed nothing during this boot, so the kernel may not have \
             started (log: {}).",
            log_path.display()
        )
    } else {
        let mut text = format!(
            "Last lines of the Android console (the whole boot is in {}):",
            log_path.display()
        );
        for line in tail {
            text.push_str("\n  ");
            text.push_str(line);
        }
        text
    };
    if let Some(why) = write_error {
        report.push_str(&format!("\nNote: {why}."));
    }
    report
}
