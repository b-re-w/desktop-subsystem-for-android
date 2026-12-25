//! Which program of the host's a guest process runs from. The guest's kernel says by which name a
//! process goes ([`dsx_kernel::spaces::Spaces::named`]), and somebody else on the host knows which
//! program that is, if any. What the names are of is the subsystem's: this only keeps who runs from
//! what, asks when nobody of a name runs, and says when the last of them ended.
//!
//! Nothing waits here. The kernel is told that the answer is not there yet, has its processor do
//! something else, and hears an interrupt when it is.

use crate::above::Above;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

/// The program of a name.
#[derive(Debug, Clone)]
pub struct Program {
    pub file: PathBuf,
    /// The process that those that run from it are children of, if there is one.
    pub above: Option<Arc<Above>>,
}

impl Program {
    /// Whether processes can still be started as this says.
    fn stands(&self) -> bool {
        self.above.as_ref().is_none_or(|above| above.runs())
    }

    /// The same without a process above.
    pub fn alone(&self) -> Self {
        Self {
            file: self.file.clone(),
            above: None,
        }
    }
}

/// A program with processes that run from it. The last of them lets go of it, however it ended.
pub struct Running {
    pub program: Program,
    ended: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Running {
    /// `ended` is called when nothing runs from `program` any more.
    pub fn new(program: Program, ended: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self {
            program,
            ended: Some(Box::new(ended)),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(ended) = self.ended.take() {
            ended();
        }
    }
}

/// Asks for the program of a name. The answer comes with [`Named::answered`]. `false` when nobody
/// answers any more.
type Ask = Box<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Default)]
struct State {
    running: BTreeMap<String, Weak<Running>>,
    /// The spaces that wait for the program of a name.
    asked: BTreeMap<String, Vec<u64>>,
    /// The spaces that have their answer, until they are closed.
    known: BTreeMap<u64, Option<Arc<Running>>>,
    /// The spaces that asked a second time ([`Named::again`]), until they are closed.
    again: BTreeSet<u64>,
}

/// The programs of the guest's processes. Nothing else is locked under it.
#[derive(Default)]
pub struct Named {
    state: Mutex<State>,
    ask: OnceLock<Ask>,
    told: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl Named {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whom to ask. Without anybody no name has a program.
    pub fn asks(&self, ask: impl Fn(&str) -> bool + Send + Sync + 'static) {
        let _ = self.ask.set(Box::new(ask));
    }

    /// Calls `told` whenever an answer came.
    pub fn on_answer(&self, told: Box<dyn Fn() + Send + Sync>) {
        let _ = self.told.set(told);
    }

    /// Whether it is known which program the process of `space`, which goes by `name`, runs from.
    /// It is asked for otherwise.
    pub fn knows(&self, space: u64, name: &str) -> bool {
        let Some(ask) = self.ask.get() else {
            return true;
        };
        let mut state = self.state();
        if state.known.contains_key(&space) {
            return true;
        }
        // One whose process above ended, which the user may do, has those that run and no more.
        let running = (state.running.get(name).and_then(Weak::upgrade))
            .filter(|running| running.program.stands());
        if let Some(running) = running {
            state.known.insert(space, Some(running));
            return true;
        }
        if let Some(waiting) = state.asked.get_mut(name) {
            if !waiting.contains(&space) {
                waiting.push(space);
            }
            return false;
        }
        if !ask(name) {
            return true;
        }
        state.asked.insert(name.to_owned(), vec![space]);
        false
    }

    /// Whether the program of the process of `space` is known by now. Nobody is asked.
    pub fn knows_already(&self, space: u64) -> bool {
        self.state().known.contains_key(&space)
    }

    /// The process of `space` could not be started as the answer says: its name is asked for anew,
    /// as what the answer named may have ended since. `false` when that was done once already.
    pub fn again(&self, space: u64) -> bool {
        let (first, gone) = {
            let mut state = self.state();
            match state.again.insert(space) {
                true => (true, state.known.remove(&space)),
                false => (false, None),
            }
        };
        drop(gone);
        first
    }

    /// The program of `name` is `running`, or none.
    pub fn answered(&self, name: &str, running: Option<Running>) {
        let running = running.map(Arc::new);
        {
            let mut state = self.state();
            state.running.retain(|_, one| one.strong_count() != 0);
            if let Some(running) = &running {
                (state.running).insert(name.to_owned(), Arc::downgrade(running));
            }
            for space in state.asked.remove(name).unwrap_or_default() {
                state.known.insert(space, running.clone());
            }
        }
        // With nobody left who asked, this is the last that has it.
        drop(running);
        self.tell();
    }

    /// Nobody answers any more: whoever waits runs from the program of every other process.
    pub fn unanswered(&self) {
        {
            let mut state = self.state();
            for space in std::mem::take(&mut state.asked).into_values().flatten() {
                state.known.insert(space, None);
            }
        }
        self.tell();
    }

    fn tell(&self) {
        if let Some(told) = self.told.get() {
            told();
        }
    }

    /// The program the process of `space` runs from, if it has one of its own.
    pub fn of(&self, space: u64) -> Option<Arc<Running>> {
        self.state().known.get(&space).cloned().flatten()
    }

    /// The space is closed. Its process, if it runs on, has its own hold on the program.
    pub fn forget(&self, space: u64) {
        let gone = {
            let mut state = self.state();
            for waiting in state.asked.values_mut() {
                waiting.retain(|one| *one != space);
            }
            state.again.remove(&space);
            state.known.remove(&space)
        };
        // It may be the last hold, whose end is told without the lock.
        drop(gone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Asked {
        named: Named,
        names: Arc<Mutex<Vec<String>>>,
        interrupts: Arc<AtomicU32>,
        ended: Arc<AtomicU32>,
    }

    impl Asked {
        fn new() -> Self {
            let made = Asked {
                named: Named::default(),
                names: Arc::default(),
                interrupts: Arc::default(),
                ended: Arc::default(),
            };
            let names = made.names.clone();
            made.named.asks(move |name| {
                names.lock().unwrap().push(name.to_owned());
                name != "nobody answers"
            });
            let interrupts = made.interrupts.clone();
            made.named.on_answer(Box::new(move || {
                interrupts.fetch_add(1, Ordering::SeqCst);
            }));
            made
        }

        fn running(&self, file: &str) -> Option<Running> {
            let ended = self.ended.clone();
            let program = Program {
                file: file.into(),
                above: None,
            };
            Some(Running::new(program, move || {
                ended.fetch_add(1, Ordering::SeqCst);
            }))
        }

        fn file(&self, space: u64) -> Option<PathBuf> {
            self.named.of(space).map(|one| one.program.file.clone())
        }

        fn counts(&self) -> (usize, u32, u32) {
            (
                self.names.lock().unwrap().len(),
                self.interrupts.load(Ordering::SeqCst),
                self.ended.load(Ordering::SeqCst),
            )
        }
    }

    #[test]
    fn fr37_processes_of_one_name_run_from_its_program_and_the_last_lets_go() {
        let asked = Asked::new();
        assert!(!asked.named.knows(1, "one"));
        assert!(!asked.named.knows(1, "one"), "asked again after nothing");
        assert!(!asked.named.knows(2, "one"));
        assert_eq!(asked.counts(), (1, 0, 0));
        asked.named.answered("one", asked.running("One.exe"));
        assert_eq!(asked.counts(), (1, 1, 0));
        // One that starts while others run asks nobody.
        for space in 1..=3 {
            assert!(asked.named.knows(space, "one"));
            assert_eq!(asked.file(space), Some("One.exe".into()));
        }
        asked.named.forget(1);
        asked.named.forget(2);
        assert_eq!(asked.counts(), (1, 1, 0));
        // The process itself may end after its space.
        let process = asked.named.of(3);
        asked.named.forget(3);
        assert_eq!(asked.counts().2, 0);
        drop(process);
        assert_eq!(asked.counts().2, 1);
        assert!(
            !asked.named.knows(4, "one"),
            "the program is asked for anew"
        );
        assert_eq!(asked.counts().0, 2);
    }

    #[test]
    fn nfr5_a_name_without_a_program_starts_from_every_others() {
        let asked = Asked::new();
        assert!(!asked.named.knows(1, "none"));
        asked.named.answered("none", None);
        assert!(asked.named.knows(1, "none"));
        assert_eq!(asked.file(1), None);

        assert!(!asked.named.knows(2, "one"));
        asked.named.unanswered();
        assert!(asked.named.knows(2, "one"));
        assert_eq!(asked.file(2), None);

        assert!(asked.named.knows(3, "nobody answers"));
        assert_eq!(asked.file(3), None);
        // Where nobody is asked, as on a host that has one program for all.
        assert!(Named::default().knows(1, "one"));
    }

    #[test]
    fn fr37_a_program_nobody_waits_for_any_more_is_let_go_at_once() {
        let asked = Asked::new();
        assert!(!asked.named.knows(1, "one"));
        // It was killed before the answer came.
        asked.named.forget(1);
        asked.named.answered("one", asked.running("One.exe"));
        assert_eq!(asked.counts().2, 1);
    }

    #[test]
    fn fr37_a_process_that_could_not_be_started_so_asks_once_more_and_no_more() {
        let asked = Asked::new();
        assert!(!asked.named.knows(1, "one"));
        asked.named.answered("one", asked.running("One.exe"));
        assert!(asked.named.again(1));
        assert_eq!(asked.counts().2, 1, "nothing runs as that answer says");
        assert!(!asked.named.knows(1, "one"));
        asked.named.answered("one", asked.running("Other.exe"));
        assert_eq!(asked.file(1), Some("Other.exe".into()));
        assert!(!asked.named.again(1));
        assert_eq!(asked.file(1), Some("Other.exe".into()));
        // Another process has its own second time.
        asked.named.forget(1);
        assert!(asked.named.again(1));
    }

    #[cfg(windows)]
    #[test]
    fn fr37_a_new_process_asks_anew_once_the_one_above_the_others_has_ended() {
        let sort = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let mut parent = std::process::Command::new(sort.join(r"System32\sort.exe"))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let asked = Asked::new();
        assert!(!asked.named.knows(1, "one"));
        let mut running = asked.running("One.exe").unwrap();
        running.program.above = Some(Arc::new(Above::open(parent.id()).unwrap()));
        asked.named.answered("one", Some(running));
        assert!(asked.named.knows(2, "one"));
        parent.kill().unwrap();
        parent.wait().unwrap();
        // Nothing changes for those that run.
        assert!(asked.named.knows(1, "one") && asked.named.knows(2, "one"));
        assert_eq!(asked.counts(), (1, 1, 0));
        assert!(!asked.named.knows(3, "one"));
        asked.named.answered("one", asked.running("One.exe"));
        assert!(asked.named.knows(4, "one"));
        assert_eq!(asked.counts(), (2, 2, 0));
        // Each answer ends with its own processes.
        asked.named.forget(1);
        asked.named.forget(2);
        assert_eq!(asked.counts().2, 1);
        asked.named.forget(3);
        asked.named.forget(4);
        assert_eq!(asked.counts().2, 2);
    }
}
