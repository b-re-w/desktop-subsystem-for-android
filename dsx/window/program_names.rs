//! The names one window program of a subsystem goes by where windows are each program's own
//! (macOS): the prefix of the Objective-C classes it registers, and the program name its threads
//! and log lines start with.
//!
//! A program sets its names once, first thing in `main` ([`set`]), and the window code reads
//! them ([`names`]). Classes of one name can be registered only once in a process, and two
//! subsystems' programs never share a process, so one set of names per process is enough. A
//! program that sets none goes by the shared core's own names ([`ProgramNames::CORE`]).

use std::ffi::CString;
use std::sync::OnceLock;

/// The names of one window program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgramNames {
    /// What the program's Objective-C classes start with.
    pub class_prefix: &'static str,
    /// The program's name: what its threads' names and its log lines start with.
    pub program: &'static str,
}

impl ProgramNames {
    /// The shared core's own names, for a program that set none.
    pub const CORE: ProgramNames = ProgramNames {
        class_prefix: "DSX",
        program: "dsx-window",
    };

    /// The Objective-C class `what`: the class prefix and `what`.
    pub fn class(&self, what: &str) -> CString {
        // A class name with a NUL in it is a mistake in the program; the prefix alone is
        // still a name the runtime takes.
        CString::new(format!("{}{what}", self.class_prefix))
            .unwrap_or_else(|_| CString::new(self.class_prefix).unwrap_or_default())
    }

    /// The name of the program's thread `what`: the program, a dash and `what`.
    pub fn thread(&self, what: &str) -> String {
        format!("{}-{what}", self.program)
    }

    /// Writes `line` to the program's log (standard error), after the program's name.
    pub fn log(&self, line: &str) {
        eprintln!("{}: {line}", self.program);
    }
}

static NAMES: OnceLock<ProgramNames> = OnceLock::new();

/// Sets this program's names. The first call counts; later ones change nothing.
pub fn set(names: ProgramNames) {
    let _ = NAMES.set(names);
}

/// This program's names: those [`set`] was given, else the shared core's own.
pub fn names() -> ProgramNames {
    NAMES.get().copied().unwrap_or(ProgramNames::CORE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_programs_classes_threads_and_log_carry_its_names() {
        let names = ProgramNames {
            class_prefix: "Abc",
            program: "abc-window",
        };
        assert_eq!(names.class("Target").as_bytes(), b"AbcTarget");
        assert_eq!(names.thread("menu"), "abc-window-menu");
    }
}
