//! What each step of a program's start costs it in memory of its own, for the window manager and the
//! service, whose memory stays for as long as the user is signed in.
//!
//! It is for measuring, and only when [`WANTED`] is set in the program's environment. The program then waits
//! [`SETTLES`] after each step, for what the step's threads do in the background, and says what it holds
//! and which libraries came with the step. Its start takes that much longer, so nothing is timed with it.

use std::sync::Mutex;
use std::time::Duration;

use dsx_base::loaded_modules::{host::loaded, ModuleWatch};

/// The variable of the environment that has the steps measured.
pub const WANTED: &str = "DSA_MEMORY_STEPS";
/// How long a step's own work has: the longest seen, the Start menu's, took two seconds.
const SETTLES: Duration = Duration::from_millis(2500);

/// The steps so far of a program that measures them.
pub struct MemorySteps {
    modules: Mutex<ModuleWatch>,
    say: Box<dyn Fn(&str) + Send + Sync>,
}

impl MemorySteps {
    /// One that has `say` write its lines, when the environment asks for it.
    pub fn wanted(say: impl Fn(&str) + Send + Sync + 'static) -> Option<Self> {
        std::env::var_os(WANTED).map(|_| {
            let steps = Self {
                modules: Mutex::new(ModuleWatch::new(loaded())),
                say: Box::new(say),
            };
            (steps.say)(&line("before the first step"));
            steps
        })
    }

    /// Waits for what `step` began, and says what the program holds after it.
    pub fn after(&self, step: &str) {
        std::thread::sleep(SETTLES);
        (self.say)(&line(&format!("after {step}")));
        let mut modules = self.modules.lock().unwrap_or_else(|held| held.into_inner());
        if let Some(line) = modules.note(&format!("{step} began"), loaded()) {
            (self.say)(&line);
        }
    }
}

fn line(when: &str) -> String {
    let private_kb = crate::compositor::trim::process_kb().map(|(_, private)| private);
    let floor = crate::compositor::committed::floor(private_kb);
    format!(
        "memory steps, {when}: {}",
        dsa_host_core::memory::floor_line(&floor)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn nfr1_a_step_says_what_the_program_holds_after_it() {
        let said = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&said);
        let steps = MemorySteps {
            modules: Mutex::new(ModuleWatch::new([])),
            say: Box::new(move |line| into.lock().unwrap().push(line.to_string())),
        };
        steps.after("the clipboard");
        let said = said.lock().unwrap();
        assert!(
            said[0].starts_with("memory steps, after the clipboard: private "),
            "{said:?}"
        );
        assert!(!said[0].contains("private ? MiB"), "{said:?}");
        // This program's libraries, none of which the list began with.
        assert!(said[1].starts_with("libraries loaded while the clipboard began ("));
    }
}
