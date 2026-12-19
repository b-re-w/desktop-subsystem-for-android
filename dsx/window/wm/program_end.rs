//! How an app's window program ended on a Mac, and whether that was a crash.
//!
//! A window host is opened through Launch Services (`open -a`), or by the window manager as a
//! plain program (`dsa-app-window --package`), and in neither case is it the window manager's
//! child, so `waitpid` cannot be used. The kernel tells any process that may signal another
//! (one of the same user) when it ends: a kqueue filter on the process (`EVFILT_PROC`) with
//! `NOTE_EXIT` posts an event when it exits, and with `NOTE_EXITSTATUS` the event's data is
//! its wait status, as `waitpid` gives it. The window manager registers it when the window
//! host attaches ([`ProgramWatch::follow`]); the kernel keeps the event until it is read, so
//! nothing runs while the program does, and the thread that reads the window host's
//! connection reads the event, waiting at most [`EXIT_WAIT`], once the connection broke
//! ([`ProgramWatch::end`]).
//!
//! A program that crashed was ended by a signal that says so: a bad memory access (`SIGSEGV`,
//! `SIGBUS`), an abort (`SIGABRT`, which a failed assertion and a Rust abort raise), an illegal
//! or trapping instruction (`SIGILL`, `SIGTRAP`, `SIGEMT`), an arithmetic fault (`SIGFPE`) or a
//! bad system call (`SIGSYS`). One the user ended (Force Quit's `SIGKILL`, a `SIGTERM`, the
//! logout's) or that returned by itself is no crash.

pub use crate::compositor::program_exit::EXIT_WAIT;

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

/// How a followed window program ended, as far as the window manager can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// It ended with this wait status.
    Status(u32),
    /// It had not ended when the wait for its end was over.
    Running,
    /// It had already ended when the window manager came to follow it (the kernel said
    /// there is no such process), between its `Attach` and the window manager reading it.
    /// Its wait status went to whoever reaped it, launchd, and cannot be read any more. That
    /// end counts as not known, so as no crash: a restart needs a crash to be seen, and
    /// restarting a program whose end is unknown could start again one the user quit.
    GoneBeforeFollowed,
    /// The kernel would not follow it, for this reason: how it ended is not known.
    NotFollowed(String),
}

impl End {
    /// The wait status, when it is known.
    pub fn status(&self) -> Option<u32> {
        match self {
            End::Status(status) => Some(*status),
            _ => None,
        }
    }

    /// How it ended, in words for the log.
    pub fn describe(&self) -> String {
        match self {
            End::Status(status) => describe_end(*status),
            End::Running => "it still runs".into(),
            End::GoneBeforeFollowed => {
                "it ended before the window manager could follow it, so how is not known".into()
            }
            End::NotFollowed(why) => format!("how it ended is not known: {why}"),
        }
    }
}

#[cfg(target_os = "macos")]
pub use watch::ProgramWatch;

#[cfg(target_os = "macos")]
#[path = "program_end.macos.rs"]
mod watch;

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
    fn nfr5_an_end_that_is_not_known_is_no_crash() {
        // Each end but a wait status says nothing of how the program ended, so the manager is
        // given none and does not count it as a crash.
        for end in [
            End::Running,
            End::GoneBeforeFollowed,
            End::NotFollowed("no kqueue".into()),
        ] {
            assert_eq!(end.status(), None, "{end:?}");
        }
        assert_eq!(End::Status(signalled(11)).status(), Some(signalled(11)));
    }

    #[test]
    fn nfr5_the_log_says_why_the_end_of_a_window_program_is_not_known() {
        assert_eq!(
            End::Status(signalled(6)).describe(),
            "ended by signal 6, an abort (SIGABRT)"
        );
        assert_eq!(End::Running.describe(), "it still runs");
        assert_eq!(
            End::GoneBeforeFollowed.describe(),
            "it ended before the window manager could follow it, so how is not known"
        );
        assert_eq!(
            End::NotFollowed("no kqueue".into()).describe(),
            "how it ended is not known: no kqueue"
        );
    }
}
