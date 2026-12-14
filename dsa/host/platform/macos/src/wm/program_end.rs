//! How an app's window program ended on a Mac, and whether that was a crash.
//!
//! A window host is opened through Launch Services (`open -a`), so it is no child of the window
//! manager: launchd starts it and reaps it, and only launchd learns its wait status. AppKit
//! hands that on to every app: `NSWorkspace` posts `NSWorkspaceDidTerminateApplicationNotification`
//! when an app ends, with the app (`NSWorkspaceApplicationKey`) and its wait status
//! (`NSWorkspaceExitStatusKey`) in the notification's user info. The window manager's main
//! thread, which runs AppKit, hears it ([`watch`]) and keeps the status of each window program
//! whose connection is open ([`ProgramEnds`]); the thread that reads a window host's connection
//! waits for it, at most [`EXIT_WAIT`], once the connection broke.
//!
//! A program that crashed was ended by a signal that says so: a bad memory access (`SIGSEGV`,
//! `SIGBUS`), an abort (`SIGABRT`, which a failed assertion and a Rust abort raise), an illegal
//! or trapping instruction (`SIGILL`, `SIGTRAP`, `SIGEMT`), an arithmetic fault (`SIGFPE`) or a
//! bad system call (`SIGSYS`). One the user ended (Force Quit's `SIGKILL`, a `SIGTERM`, the
//! logout's) or that returned by itself is no crash.

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

pub use dsa_host_core::compositor::program_exit::EXIT_WAIT;

/// The signals that end a program that crashed, with macOS's numbers.
const CRASH_SIGNALS: [(u32, &str); 8] = [
    (4, "an illegal instruction (SIGILL)"),
    (5, "a trap (SIGTRAP)"),
    (6, "an abort (SIGABRT)"),
    (7, "an emulator trap (SIGEMT)"),
    (8, "an arithmetic fault (SIGFPE)"),
    (10, "a bus error (SIGBUS)"),
    (11, "a bad memory access (SIGSEGV)"),
    (12, "a bad system call (SIGSYS)"),
];

/// The signal that ended a program whose wait status is `status`, if a signal did
/// (`WIFSIGNALED`): the low seven bits, neither 0 (it exited) nor 0x7f (it is stopped).
fn signal_of(status: u32) -> Option<u32> {
    let signal = status & 0x7f;
    (signal != 0 && signal != 0x7f).then_some(signal)
}

/// Whether a program whose wait status is `status` crashed.
pub fn ended_by_crash(status: u32) -> bool {
    signal_of(status).is_some_and(|signal| CRASH_SIGNALS.iter().any(|(s, _)| *s == signal))
}

/// The wait status, in words for the log.
pub fn describe_end(status: u32) -> String {
    match signal_of(status) {
        Some(signal) => match CRASH_SIGNALS.iter().find(|(s, _)| *s == signal) {
            Some((_, what)) => format!("ended by signal {signal}, {what}"),
            None => format!("ended by signal {signal}"),
        },
        None => format!("exited with code {}", (status >> 8) & 0xff),
    }
}

/// The ends of the window programs whose connection is open, as AppKit tells them.
#[derive(Debug, Default)]
pub struct ProgramEnds {
    /// By process: `None` while it runs; once it ended, its wait status when AppKit gave one.
    ends: Mutex<BTreeMap<u32, Option<Option<u32>>>>,
    ended: Condvar,
}

impl ProgramEnds {
    pub const fn new() -> ProgramEnds {
        ProgramEnds {
            ends: Mutex::new(BTreeMap::new()),
            ended: Condvar::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u32, Option<Option<u32>>>> {
        self.ends.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The window program of process `pid` connected: its end is kept when it comes.
    pub fn follow(&self, pid: u32) {
        self.lock().insert(pid, None);
    }

    /// Process `pid` ended, with the wait status `status` when AppKit gave one. Only a
    /// followed process is kept: AppKit tells of every app that ends.
    pub fn ended(&self, pid: u32, status: Option<u32>) {
        let mut ends = self.lock();
        if let Some(end) = ends.get_mut(&pid) {
            *end = Some(status);
            self.ended.notify_all();
        }
    }

    /// How process `pid` ended, waiting at most `wait` for it to end, and lets it go. `None`
    /// while it runs, or when it ended without a status.
    pub fn take(&self, pid: u32, wait: Duration) -> Option<u32> {
        let deadline = Instant::now() + wait;
        let mut ends = self.lock();
        loop {
            match ends.get(&pid) {
                Some(Some(status)) => {
                    let status = *status;
                    ends.remove(&pid);
                    return status;
                }
                Some(None) => {}
                None => return None,
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                ends.remove(&pid);
                return None;
            }
            ends = self
                .ended
                .wait_timeout(ends, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Process `pid`'s connection ended without its program ending, or it was taken: it is no
    /// longer followed.
    pub fn forget(&self, pid: u32) {
        self.lock().remove(&pid);
    }
}

/// The ends of this window manager's window programs.
pub static PROGRAM_ENDS: ProgramEnds = ProgramEnds::new();

#[cfg(target_os = "macos")]
pub use watch::watch;

#[cfg(target_os = "macos")]
mod watch {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;

    use super::PROGRAM_ENDS;
    use crate::objc::{class, ns_string};

    /// Hears each app that ends for as long as the window manager runs, and keeps the wait
    /// status of the window programs among them. Call on the main thread, which runs AppKit:
    /// the notification comes on its queue.
    pub fn watch() {
        unsafe {
            let Ok(workspaces) = class(c"NSWorkspace") else {
                return;
            };
            let workspace: *mut AnyObject = msg_send![workspaces, sharedWorkspace];
            if workspace.is_null() {
                return;
            }
            // The workspace's notifications come on its own center, not the default one.
            let center: *mut AnyObject = msg_send![workspace, notificationCenter];
            let Ok(queues) = class(c"NSOperationQueue") else {
                return;
            };
            let main_queue: *mut AnyObject = msg_send![queues, mainQueue];
            if center.is_null() || main_queue.is_null() {
                return;
            }
            let ended = RcBlock::new(|note: *mut AnyObject| application_ended(note));
            let none: *mut AnyObject = std::ptr::null_mut();
            let observer: Option<Retained<AnyObject>> = msg_send![
                center,
                addObserverForName: &*ns_string("NSWorkspaceDidTerminateApplicationNotification"),
                object: none,
                queue: main_queue,
                usingBlock: &*ended
            ];
            // The window manager listens until it quits, which ends the process.
            std::mem::forget(observer);
        }
    }

    /// An app ended: its process and its wait status from the notification's user info.
    fn application_ended(note: *mut AnyObject) {
        // SAFETY: `note` is the notification AppKit hands the observer, or null.
        unsafe { read_end(note) }
    }

    /// [`application_ended`] for a notification `note` that is live or null.
    unsafe fn read_end(note: *mut AnyObject) {
        if note.is_null() {
            return;
        }
        let info: *mut AnyObject = msg_send![note, userInfo];
        if info.is_null() {
            return;
        }
        let app: *mut AnyObject =
            msg_send![info, objectForKey: &*ns_string("NSWorkspaceApplicationKey")];
        if app.is_null() {
            return;
        }
        let pid: i32 = msg_send![app, processIdentifier];
        let Ok(pid) = u32::try_from(pid) else {
            return;
        };
        let status: *mut AnyObject =
            msg_send![info, objectForKey: &*ns_string("NSWorkspaceExitStatusKey")];
        let status = (!status.is_null()).then(|| {
            let status: i32 = msg_send![status, intValue];
            status as u32
        });
        PROGRAM_ENDS.ended(pid, status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wait status of a program ended by `signal`, as `waitpid` gives it.
    fn signalled(signal: u32) -> u32 {
        signal
    }

    /// The wait status of a program that exited with `code`.
    fn exited(code: u32) -> u32 {
        code << 8
    }

    #[test]
    fn nfr5_a_window_program_a_fault_or_an_abort_ended_crashed() {
        for signal in [4, 5, 6, 7, 8, 10, 11, 12] {
            assert!(ended_by_crash(signalled(signal)), "signal {signal}");
        }
        // With a core dump, the same signal.
        assert!(ended_by_crash(0x80 | 11));
    }

    #[test]
    fn nfr5_a_window_program_the_user_ended_or_that_returned_did_not_crash() {
        // Returned 0 or 1, a Rust panic's 101, Force Quit's SIGKILL, SIGTERM, SIGINT, SIGHUP.
        for status in [
            exited(0),
            exited(1),
            exited(101),
            signalled(9),
            signalled(15),
            signalled(2),
            signalled(1),
        ] {
            assert!(!ended_by_crash(status), "status {status:#x}");
        }
        // A stopped program has not ended.
        assert!(!ended_by_crash(0x7f | (11 << 8)));
    }

    #[test]
    fn nfr5_the_log_says_how_a_window_program_ended() {
        assert_eq!(
            describe_end(signalled(11)),
            "ended by signal 11, a bad memory access (SIGSEGV)"
        );
        assert_eq!(describe_end(signalled(9)), "ended by signal 9");
        assert_eq!(describe_end(exited(1)), "exited with code 1");
    }

    #[test]
    fn nfr5_the_end_of_a_followed_window_program_is_kept_until_taken() {
        let ends = ProgramEnds::new();
        // Another app's end is not kept.
        ends.ended(41, Some(signalled(11)));
        assert_eq!(ends.take(41, Duration::ZERO), None);
        ends.follow(42);
        ends.ended(42, Some(signalled(11)));
        assert_eq!(ends.take(42, Duration::ZERO), Some(signalled(11)));
        // Taken once.
        assert_eq!(ends.take(42, Duration::ZERO), None);
        // An end without a status says nothing of how.
        ends.follow(43);
        ends.ended(43, None);
        assert_eq!(ends.take(43, Duration::from_secs(5)), None);
    }

    #[test]
    fn nfr5_a_window_program_that_still_runs_is_waited_for_only_so_long() {
        let ends = ProgramEnds::new();
        ends.follow(44);
        let started = Instant::now();
        assert_eq!(ends.take(44, Duration::from_millis(50)), None);
        assert!(started.elapsed() >= Duration::from_millis(50));
        // And is let go.
        ends.ended(44, Some(signalled(11)));
        assert_eq!(ends.take(44, Duration::ZERO), None);
    }

    #[test]
    fn nfr5_an_end_that_comes_while_the_reader_waits_wakes_it() {
        let ends = std::sync::Arc::new(ProgramEnds::new());
        ends.follow(45);
        let teller = std::sync::Arc::clone(&ends);
        let told = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            teller.ended(45, Some(signalled(6)));
        });
        assert_eq!(ends.take(45, Duration::from_secs(10)), Some(signalled(6)));
        told.join().unwrap();
    }
}
