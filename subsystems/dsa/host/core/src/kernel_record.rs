//! What a boot of Android's kernel showed, and what the session is told from it: why a boot is
//! late, how it failed and on which side, and what its console says of a crash.
//!
//! A host's launcher starts the kernel's program, hands what it prints to [`KernelRun::printed`]
//! and its end to [`KernelRun::ended`], and answers the session from the [`KernelRecord`] it
//! keeps. So every host judges a boot alike. A program of the boot's that ends wrongly says so on
//! the same console ([`dsx_process::crash`]), and [`KernelRun::fell`] keeps what it was doing.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use dsx_process::contain::Contained;
use dsx_process::crash::{Fallen, Watch, DUMP};
use dsx_process::ending::starts_again;
use dsx_process::last_lines::LastLines;
use dsx_process::orders::code;

use crate::boot_signs::{explain_unfinished_boot, explain_unreachable_agent, BootSigns, BootWords};
use crate::console_record::{ConsoleFile, ConsoleLog};
use crate::crash_record::{LastEnd, Records};
use crate::guest_crash::ConsoleWatch;
use crate::kernel_launch::KernelEnd;
use crate::session::{GuestExit, GuestStall};
use crate::start_failure::FailureSide;

/// One boot, from the start of the kernel's program until the launcher let go of it. The thread
/// that reads the kernel's console holds a clone.
#[derive(Clone)]
pub struct KernelRun {
    console: Arc<Mutex<Console>>,
    end: Arc<KernelEnd>,
    records: Option<Records>,
    /// Where the user's data is.
    data: Option<PathBuf>,
    /// Android's last lines, which whoever writes down the end takes.
    lines: Arc<Mutex<Option<LastLines>>>,
}

struct Console {
    log: ConsoleLog,
    crash: ConsoleWatch,
    /// Takes what the programs say as they end wrongly out of what they print.
    watch: Option<Watch>,
    /// The code the kernel's process said it ends with. The host has another, since it is ended
    /// while it waits.
    said: Option<u32>,
    /// The launcher is ending it.
    stopping: bool,
}

impl Console {
    fn show(&mut self, bytes: &[u8]) {
        self.log.record(bytes);
        self.crash.feed(&String::from_utf8_lossy(bytes));
    }
}

impl KernelRun {
    fn console(&self) -> MutexGuard<'_, Console> {
        self.console.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The kernel's program runs. Until its end is written, whoever finds this knows that there
    /// was nobody to write it. A program that could not be started leaves the last boot's end.
    pub fn runs(&self) {
        if let Some(records) = &self.records {
            records.write_end(LastEnd::Running);
        }
    }

    /// Android's last lines, for a host that gives its program the open file.
    pub fn with_lines<T>(&self, work: impl FnOnce(&LastLines) -> T) -> Option<T> {
        let lines = self.lines.lock().unwrap_or_else(|held| held.into_inner());
        lines.as_ref().map(work)
    }

    /// The kernel's program, or one it runs, printed `bytes`. Gives those that said they cannot
    /// go on, each of which waits for [`KernelRun::fell`].
    pub fn printed(&self, bytes: &[u8]) -> Vec<Fallen> {
        let mut console = self.console();
        let mut fallen = Vec::new();
        match console.watch.take() {
            Some(mut watch) => {
                watch.read(bytes, |shown| console.show(shown), |one| fallen.push(one));
                console.watch = Some(watch);
            }
            None => console.show(bytes),
        }
        fallen
    }

    /// Keeps what a program that waits was doing, and ends it.
    pub fn fell(&self, fallen: &Fallen, kernel: &Contained) {
        if fallen.kernel {
            self.console().said = Some(fallen.code);
        }
        if let (Some(records), Some(ending)) = (&self.records, DUMP) {
            records.keep(fallen, ending, |file| fallen.dump(kernel, file));
        }
        if let Err(why) = fallen.end(kernel) {
            eprintln!("a program of Android's that cannot go on could not be ended: {why}");
        }
    }

    /// The kernel's program ended with `code`, and everything it printed was handed over.
    pub fn ended(&self, code: Result<u32, String>) {
        let (code, stopping) = {
            let mut console = self.console();
            let rest = (console.watch.as_mut()).map_or_else(Vec::new, Watch::rest);
            console.show(&rest);
            if let Some(line) = data_line(self.data.as_deref(), &console.log.signs()) {
                eprintln!("{line}");
            }
            (console.said.map_or(code, Ok), console.stopping)
        };
        if let Some(records) = &self.records {
            let lines = (self.lines.lock())
                .unwrap_or_else(|held| held.into_inner())
                .take();
            if let Some(lines) = &lines {
                records.keep_lines(lines);
            }
            records.write_end(LastEnd::of(&code, stopping));
        }
        self.end.ended(code);
    }
}

/// The log's line for how the kernel whose console showed `signs` left Android's data, which is in
/// `data`. The kernel's end alone does not say: it ends as well when Android could not unmount
/// `/data`, and when it is ended by force. What says it is the kernel's own last words of its disks. A
/// kernel that never ran left nothing.
fn data_line(data: Option<&Path>, signs: &BootSigns) -> Option<String> {
    if !signs.kernel_entered {
        return None;
    }
    let of = data.map_or_else(String::new, |data| format!(" in {}", data.display()));
    let left = &signs.left_unwritten;
    Some(if !left.is_empty() {
        format!(
            "disk: Android did not leave its data clean{of}: it was not unmounted ({}), so its \
             journal has to be replayed",
            left.join(", ")
        )
    } else if signs.ended_clean {
        format!("disk: Android left /data clean{of}")
    } else {
        format!(
            "disk: Android did not leave /data clean{of}: its kernel did not end by itself, so \
             the journal has to be replayed and what was not written yet is lost"
        )
    })
}

/// The boots of one user's Android: the one that runs, and what the last one left to say.
pub struct KernelRecord {
    words: BootWords<'static>,
    /// What Android's log has shown while it boots ([`crate::boot_signs::watch_boot_signs`]).
    /// The kernel's console carries none of Android's own programs' words.
    log_signs: Arc<Mutex<BootSigns>>,
    run: Option<(KernelRun, Option<PathBuf>)>,
    report: Option<String>,
    crash: Option<String>,
    records: Option<Records>,
    /// What the kernel that starts next says its end with.
    watch: Option<Watch>,
    /// Where Android's last lines go in the boot that starts next.
    lines: Option<LastLines>,
}

impl KernelRecord {
    pub fn new(words: BootWords<'static>) -> KernelRecord {
        KernelRecord {
            words,
            log_signs: Arc::default(),
            run: None,
            report: None,
            crash: None,
            records: None,
            watch: None,
            lines: None,
        }
    }

    /// Has what stays of each boot kept in `records`.
    pub fn keep_in(&mut self, records: Records) {
        self.records = Some(records);
    }

    /// The bootconfig line that tells the boot that starts why the last one ended.
    pub fn bootconfig(&self) -> String {
        (self.records.as_ref()).map_or_else(String::new, Records::bootconfig)
    }

    /// Makes the file for Android's last lines in the boot that starts, which finds the end of
    /// the last boot in it: before the log `console` has the new boot. Gives where it is. Android
    /// runs without it too.
    pub fn begin_lines(&mut self, console: &ConsoleFile) -> Option<PathBuf> {
        let records = self.records.as_ref()?;
        match records.begin_lines(console) {
            Ok(lines) => {
                self.lines = Some(lines);
                Some(records.ring())
            }
            Err(why) => {
                eprintln!("the end of Android's log will not be kept: {why}");
                None
            }
        }
    }

    /// Gives the kernel's program that starts next what it says its end with, first on its
    /// `input`.
    pub fn watch(&mut self, input: &mut File) -> Result<(), String> {
        let watch = Watch::new(crate::crash_record::word()?);
        watch
            .begin(input)
            .map_err(|why| format!("the kernel's input could not be written: {why}"))?;
        self.watch = Some(watch);
        Ok(())
    }

    /// Where whoever reads Android's log while it boots counts what it shows.
    pub fn log_signs(&self) -> Arc<Mutex<BootSigns>> {
        Arc::clone(&self.log_signs)
    }

    /// A start begins: nothing of an earlier boot is said of it.
    pub fn starting(&mut self) {
        (self.run, self.report, self.crash) = (None, None, None);
        (self.watch, self.lines) = (None, None);
        *self.log_signs.lock().unwrap_or_else(|e| e.into_inner()) = BootSigns::default();
    }

    /// The kernel's program is about to be started, and prints to `log`. The user's data is in
    /// `data`.
    pub fn started(&mut self, log: ConsoleLog, data: Option<PathBuf>) -> KernelRun {
        let run = KernelRun {
            console: Arc::new(Mutex::new(Console {
                log,
                crash: ConsoleWatch::new(),
                watch: self.watch.take(),
                said: None,
                stopping: false,
            })),
            end: Arc::default(),
            data: data.clone(),
            records: self.records.clone(),
            lines: Arc::new(Mutex::new(self.lines.take())),
        };
        self.run = Some((run.clone(), data));
        run
    }

    /// The launcher ends the kernel that runs: one that had not ended by itself was stopped.
    pub fn stopping(&self) {
        if let Some(run) = self.running() {
            run.console().stopping = true;
        }
    }

    /// The launcher lets go of the kernel that ran, whose end [`KernelRecord::wait`] saw.
    pub fn stopped(&mut self) {
        if let Some((run, _)) = self.run.take() {
            let console = run.console();
            self.report = Some(console.log.failure_report());
            self.crash = console.crash.report();
        }
    }

    fn running(&self) -> Option<&KernelRun> {
        self.run.as_ref().map(|(run, _)| run)
    }

    /// Waits up to `timeout` for the kernel's end, and says whether it came.
    pub fn wait(&self, timeout: Duration) -> bool {
        self.running().is_none_or(|run| run.end.wait(timeout))
    }

    /// How the kernel ended by itself, once it has.
    pub fn exited(&self) -> Option<String> {
        self.running()?.end.exited()
    }

    /// Whether the kernel ended so that the guest starts again at once ([`starts_again`]).
    pub fn starts_again(&self, was_up: bool) -> bool {
        let code = self.running().and_then(|run| run.end.code()?.ok());
        starts_again(code.map(|code| code as i32), was_up)
    }

    /// Has `exit` told when the kernel that runs ends, with a line in the log of `id`. False
    /// when none runs.
    pub fn notify_exit(&self, id: &str, exit: GuestExit) -> bool {
        let run = self.running();
        if let Some(run) = run {
            run.end.tell(id, exit);
        }
        run.is_some()
    }

    /// The last lines of the console of the boot that runs, or of the last one.
    pub fn diagnostics(&self) -> Option<String> {
        self.report
            .clone()
            .or_else(|| Some(self.running()?.console().log.failure_report()))
    }

    /// The console around a crash of the kernel in the last boot.
    pub fn crash_console(&self) -> Option<String> {
        self.crash
            .clone()
            .or_else(|| self.running()?.console().crash.report())
    }

    /// The side the boot failed on.
    ///
    /// The host's, when the kernel's program was never started, when it could not run the kernel
    /// on this computer, when something of the host ended it (it was killed, or its own code
    /// failed), and when the kernel printed nothing: the same image starts once the host works.
    /// Otherwise the kernel ran, and ended itself or never got ready: the image may be to blame.
    pub fn failure_side(&self) -> FailureSide {
        let Some(run) = self.running() else {
            return FailureSide::Host;
        };
        let ended = run.end.code();
        if matches!(ended, Some(Ok(ended)) if ended == u32::from(code::UNUSABLE)) {
            return FailureSide::Guest;
        }
        let host_ended_it = match ended {
            None => false,
            Some(Ok(ended)) => !code::KERNELS_OWN.map(u32::from).contains(&ended),
            Some(Err(_)) => true,
        };
        FailureSide::from_ended_vm(
            host_ended_it,
            Some(run.console().log.signs().kernel_entered),
        )
    }

    /// What the console and Android's log have shown of the boot that runs.
    fn signs(&self) -> Option<BootSigns> {
        let mut signs = self.running()?.console().log.signs();
        signs.merge(&self.log_signs.lock().unwrap_or_else(|e| e.into_inner()));
        Some(signs)
    }

    /// Whether Android's agent was refused its channel, as on a disk made under other signing
    /// keys.
    pub fn agent_refused_for_keys(&self) -> bool {
        (self.signs()).is_some_and(|signs| signs.agent_refused_for_keys())
    }

    /// What to tell the user about the boot that runs and is late.
    pub fn explain_stall(&self, stall: GuestStall) -> Option<String> {
        let (run, data) = self.run.as_ref()?;
        let signs = self.signs()?;
        let log = run.console().log.path().to_path_buf();
        Some(match stall {
            GuestStall::BootUnfinished => explain_unfinished_boot(&signs, &log, &self.words),
            GuestStall::AgentUnreachable => {
                explain_unreachable_agent(&signs, &log, data.as_deref(), &self.words)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const WORDS: BootWords<'static> = BootWords {
        renderer_note: "The renderer is in the window manager.",
        start_over: "run `dsa stop` and move",
    };
    const ENTERED: &[u8] = b"hosted: the kernel is in the host process\n";
    const REFUSED: &str = "servicemanager: avc:  denied  { find } for pid=812 uid=10099 \
        name=io.github.thisisthepy.dsa.channel.IChannel/default scontext=u:r:priv_app:s0";

    /// A folder of its own for one boot's log, which goes with it.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The log in `folder`, which the host writes with its user's own rights.
    fn log_in(folder: &std::path::Path) -> ConsoleFile {
        ConsoleFile {
            path: folder.join("android.log"),
            user_folder: None,
        }
    }

    fn started() -> (KernelRecord, KernelRun, Folder) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("dsa-kernel-record-{}-{number}", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let mut record = KernelRecord::new(WORDS);
        record.starting();
        let log = ConsoleLog::begin_boot(&log_in(&folder.0), "a boot\n");
        let run = record.started(log, Some("/data/of/a".into()));
        (record, run, folder)
    }

    #[test]
    fn fr14_nfr5_a_kernel_the_host_ended_is_the_hosts_failure_not_the_images() {
        // Killed (Task Manager ends a program with 1), ended by a signal, failed in the host's own
        // code, or its end cannot be read.
        for ended in [
            Ok(1),
            Ok(137),
            Ok(0xC000_0005),
            Ok(code::NOT_RUN.into()),
            // The host had no memory left for it.
            Ok(code::HOST_REFUSED.into()),
            Err("no such process".to_owned()),
        ] {
            let (record, run, _folder) = started();
            run.printed(ENTERED);
            assert_eq!(record.failure_side(), FailureSide::Guest);
            run.ended(ended.clone());
            assert_eq!(record.failure_side(), FailureSide::Host, "{ended:?}");
        }
        // The kernel halted, panicked, or its code faulted.
        for ended in code::KERNELS_OWN {
            let (record, run, _folder) = started();
            run.printed(ENTERED);
            run.ended(Ok(ended.into()));
            assert_eq!(record.failure_side(), FailureSide::Guest, "{ended}");
        }
    }

    #[test]
    fn fr14_a_kernel_that_never_said_a_word_is_the_hosts_failure() {
        let mut record = KernelRecord::new(WORDS);
        record.starting();
        assert_eq!(record.failure_side(), FailureSide::Host, "never started");
        let (record, run, _folder) = started();
        assert_eq!(record.failure_side(), FailureSide::Host);
        // The program that runs it may have said something of the host's.
        run.printed(b"the camera cannot be opened\n");
        assert_eq!(record.failure_side(), FailureSide::Host);
        run.printed(ENTERED);
        assert_eq!(record.failure_side(), FailureSide::Guest);
        // A kernel no host can run is the image's, though it says nothing.
        let (record, run, _folder) = started();
        run.ended(Ok(code::UNUSABLE.into()));
        assert_eq!(record.failure_side(), FailureSide::Guest);
    }

    #[test]
    fn fr2_a_late_boot_is_explained_from_the_console_and_androids_log() {
        let (mut record, run, _folder) = started();
        run.printed(ENTERED);
        let said = |record: &KernelRecord, stall| record.explain_stall(stall).unwrap();
        assert!(said(&record, GuestStall::BootUnfinished).contains("android.log"));
        assert!(!record.agent_refused_for_keys());
        record.log_signs().lock().unwrap().read_line(REFUSED);
        assert!(record.agent_refused_for_keys());
        let why = said(&record, GuestStall::AgentUnreachable);
        assert!(why.contains("signed with other keys"), "{why}");
        assert!(why.contains("/data/of/a"), "{why}");
        // The next boot is told apart from this one.
        run.ended(Ok(0));
        record.stopped();
        assert_eq!(record.explain_stall(GuestStall::AgentUnreachable), None);
        record.starting();
        assert_eq!(*record.log_signs().lock().unwrap(), BootSigns::default());
    }

    #[test]
    fn fr2_the_log_says_whether_a_kernel_left_data_clean() {
        const CLEAN: &[u8] = b"[  9.1] hosted: ended with every file system written\n";
        const DATA3: &[u8] = b"[  9.1] hosted: ended with a file system to be written on data3\n";
        let line = |printed: &[&[u8]]| {
            let (record, run, _folder) = started();
            for bytes in printed {
                run.printed(bytes);
            }
            let signs = record.running().unwrap().console().log.signs();
            data_line(run.data.as_deref(), &signs)
        };
        assert_eq!(line(&[]), None, "no kernel ran");
        let clean = line(&[ENTERED, CLEAN]).unwrap();
        assert!(clean.contains("left /data clean in /data/of/a"), "{clean}");
        let mounted = line(&[ENTERED, DATA3]).unwrap();
        assert!(
            mounted.contains("did not leave its data clean"),
            "{mounted}"
        );
        assert!(mounted.contains("(data3)"), "{mounted}");
        // Ended by force, or by a crash: it had no last words.
        let cut_off = line(&[ENTERED]).unwrap();
        assert!(cut_off.contains("did not leave /data clean"), "{cut_off}");
    }

    #[test]
    fn fr21_the_end_of_each_boot_is_written_down_for_the_next() {
        let folder = std::env::temp_dir().join(format!("dsa-kernel-ends-{}", std::process::id()));
        let _gone = Folder(folder.clone());
        let mut record = KernelRecord::new(WORDS);
        record.keep_in(Records::new(folder.join("crash"), None));
        assert_eq!(record.bootconfig(), "");
        let mut boot = |ended: u32, stopping: bool| {
            record.starting();
            let log = ConsoleLog::begin_boot(&log_in(&folder), "a boot\n");
            let before = record.bootconfig();
            let run = record.started(log, None);
            assert_eq!(record.bootconfig(), before, "it may not start at all");
            run.runs();
            let cut_off = record.bootconfig();
            if stopping {
                record.stopping();
            }
            run.ended(Ok(ended));
            record.stopped();
            (cut_off, record.bootconfig())
        };
        let (cut_off, next) = boot(code::RESTARTED.into(), true);
        assert!(
            cut_off.contains("hard"),
            "a service that is gone wrote nothing more"
        );
        assert!(next.contains("\"reboot\""), "{next}");
        assert!(boot(code::PANICKED.into(), false)
            .1
            .contains("kernel_panic"));
        assert!(boot(1, true).1.contains("hard"));
    }

    #[test]
    fn fr21_nfr5_a_kernel_that_said_its_end_ended_with_that() {
        let folder = std::env::temp_dir().join(format!("dsa-kernel-said-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let _gone = Folder(folder.clone());
        let mut record = KernelRecord::new(WORDS);
        record.starting();
        // The word goes first on the input, and is in no file and no report.
        let path = folder.join("input");
        record.watch(&mut File::create(&path).unwrap()).unwrap();
        let word = std::fs::read(&path).unwrap();
        assert_eq!(word.len(), dsx_process::crash::WORD);
        let word: String = word.iter().map(|byte| format!("{byte:02x}")).collect();
        let log = ConsoleLog::begin_boot(&log_in(&folder), "a boot\n");
        let run = record.started(log, None);
        assert_eq!(run.printed(ENTERED), []);
        let line = format!("dsx-crash {word} kernel 10 11 3 0 0\n");
        let fallen = run.printed(line.as_bytes());
        assert_eq!((fallen.len(), fallen[0].code), (1, code::FAULTED.into()));
        run.console().said = Some(fallen[0].code);
        // It was ended while it waited, which is not whose failure it is.
        run.ended(Ok(1));
        assert_eq!(record.failure_side(), FailureSide::Guest);
        assert!(!record.diagnostics().unwrap().contains(&word));
        let kept = std::fs::read_to_string(folder.join("android.log")).unwrap();
        assert!(!kept.contains(&word), "{kept}");
    }

    #[test]
    fn nfr5_a_crashed_kernels_console_is_kept_past_its_end() {
        let (mut record, run, _folder) = started();
        run.printed(b"[    1.0] Kernel panic - not syncing: Attempted to kill init!\n");
        run.ended(Ok(code::PANICKED.into()));
        record.stopped();
        assert!(record.crash_console().unwrap().contains("Kernel panic"));
        assert!(record.diagnostics().unwrap().contains("Kernel panic"));
        record.starting();
        assert_eq!((record.crash_console(), record.diagnostics()), (None, None));
    }
}
