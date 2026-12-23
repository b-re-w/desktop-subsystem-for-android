//! What a boot of Android's kernel showed, and what the session is told from it: why a boot is
//! late, how it failed and on which side, and what its console says of a crash.
//!
//! A host's launcher starts the kernel's program, hands what it prints to [`KernelRun::printed`]
//! and its end to [`KernelRun::ended`], and answers the session from the [`KernelRecord`] it
//! keeps. So every host judges a boot alike.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use dsx_process::orders::code;

use crate::boot_signs::{explain_unfinished_boot, explain_unreachable_agent, BootSigns, BootWords};
use crate::console_record::ConsoleLog;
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
}

struct Console {
    log: ConsoleLog,
    crash: ConsoleWatch,
}

impl KernelRun {
    fn console(&self) -> MutexGuard<'_, Console> {
        self.console.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The kernel's program printed `bytes`.
    pub fn printed(&self, bytes: &[u8]) {
        let mut console = self.console();
        console.log.record(bytes);
        console.crash.feed(&String::from_utf8_lossy(bytes));
    }

    /// The kernel's program ended with `code`, and everything it printed was handed over.
    pub fn ended(&self, code: Result<u32, String>) {
        self.end.ended(code);
    }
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
}

impl KernelRecord {
    pub fn new(words: BootWords<'static>) -> KernelRecord {
        KernelRecord {
            words,
            log_signs: Arc::default(),
            run: None,
            report: None,
            crash: None,
        }
    }

    /// Where whoever reads Android's log while it boots counts what it shows.
    pub fn log_signs(&self) -> Arc<Mutex<BootSigns>> {
        Arc::clone(&self.log_signs)
    }

    /// A start begins: nothing of an earlier boot is said of it.
    pub fn starting(&mut self) {
        (self.run, self.report, self.crash) = (None, None, None);
        *self.log_signs.lock().unwrap_or_else(|e| e.into_inner()) = BootSigns::default();
    }

    /// The kernel's program was started, and prints to `log`. The user's data is in `data`.
    pub fn started(&mut self, log: ConsoleLog, data: Option<PathBuf>) -> KernelRun {
        let run = KernelRun {
            console: Arc::new(Mutex::new(Console {
                log,
                crash: ConsoleWatch::new(),
            })),
            end: Arc::default(),
        };
        self.run = Some((run.clone(), data));
        run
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
    use crate::console_record::ConsoleFile;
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

    fn started() -> (KernelRecord, KernelRun, Folder) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("dsa-kernel-record-{}-{number}", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let mut record = KernelRecord::new(WORDS);
        record.starting();
        let log = ConsoleLog::begin_boot(
            &ConsoleFile {
                path: folder.0.join("android.log"),
                user_folder: None,
            },
            "a boot\n",
        );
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
