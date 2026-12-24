//! What the guest's memory is, as its kernel says it when the host asks: every process by the name
//! it has now, and what the kernel uses its own memory for (`linux/arch/hosted/mm/census.c`).
//!
//! Nothing is kept between two questions. [`Census::ask`] has the kernel's first processor take an
//! interrupt, a worker of the kernel tells, and whoever asked waits for the end of it.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A process of the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    /// Its address space, as [`crate::spaces::Spaces`] numbers it.
    pub space: u64,
    /// Its number and its user in the guest.
    pub pid: u32,
    pub user: u32,
    /// How readily the kernel ends it for its memory (`oom_score_adj`).
    pub adjustment: i32,
    /// The first word of its command line now, or what the kernel calls it.
    pub name: String,
}

/// What the kernel uses its memory for, in KiB. A page whose bytes are in the memory of the
/// process that uses it is in none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Figures {
    /// Memory that programs of the guest made to share.
    pub shared_memory: u64,
    /// Contents of files.
    pub files: u64,
    /// Names of files and what is known of them, which the kernel can drop.
    pub names: u64,
    /// The kernel's other records.
    pub records: u64,
    pub page_tables: u64,
    /// The threads' stacks in the kernel.
    pub stacks: u64,
    pub per_processor: u64,
    /// What programs of the host are lent.
    pub lent: u64,
    /// Free blocks too small to go back to the host by themselves, and not given back yet.
    pub free: u64,
    /// The pages of files of the host that programs of the guest have in place, which are none of
    /// the kernel's memory.
    pub files_in_place: u64,
    /// Free blocks the host has back although the piece of memory they are in is still there. A
    /// host that counts pieces counts them as the kernel's ([`Figures::in_use`]).
    pub given_back: u64,
}

impl Figures {
    /// The kernel's words, in the order of `mm/census.c`. `None` for any other number of them.
    fn from_words(words: &[u64]) -> Option<Self> {
        let &[shared_memory, files, names, records, page_tables, stacks, per_processor, lent, free, files_in_place, given_back] =
            words
        else {
            return None;
        };
        Some(Self {
            shared_memory,
            files,
            names,
            records,
            page_tables,
            stacks,
            per_processor,
            lent,
            free,
            files_in_place,
            given_back,
        })
    }

    /// What the kernel's memory takes of the host's, in KiB, when the pieces of it that are there
    /// are `pieces`: a piece stays for as long as one of its pages is in use, and the host has the
    /// memory of the free ones it was told of.
    pub fn in_use(&self, pieces: u64) -> u64 {
        pieces.saturating_sub(self.given_back)
    }
}

/// All the kernel said to one question.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Told {
    pub processes: Vec<Process>,
    /// `None` when the kernel could not count.
    pub figures: Option<Figures>,
}

#[derive(Default)]
enum State {
    /// Nobody asked, or whoever did stopped waiting.
    #[default]
    Idle,
    /// Asked: what the kernel still says to an earlier question is not the answer.
    Asked,
    Telling(Told),
    Done(Told),
}

/// Where the kernel's answer goes.
#[derive(Default)]
pub struct Census {
    /// Held by whoever asks, so one question is answered at a time.
    asking: Mutex<()>,
    state: Mutex<State>,
    done: Condvar,
}

fn locked<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(|held| held.into_inner())
}

impl Census {
    pub const fn new() -> Self {
        Self {
            asking: Mutex::new(()),
            state: Mutex::new(State::Idle),
            done: Condvar::new(),
        }
    }

    /// Has `raise` ask the kernel, and waits for what it says, at most until `wait` is over: a
    /// kernel that ends or that the host stopped says nothing. `None` then, or when `raise` says
    /// there is no kernel.
    pub fn ask(&self, wait: Duration, raise: impl FnOnce() -> bool) -> Option<Told> {
        let _asking = locked(&self.asking);
        *locked(&self.state) = State::Asked;
        let until = Instant::now() + wait;
        let mut state = match raise() {
            true => locked(&self.state),
            false => {
                *locked(&self.state) = State::Idle;
                return None;
            }
        };
        while !matches!(*state, State::Done(_)) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = (self.done.wait_timeout(state, left))
                .unwrap_or_else(|held| held.into_inner())
                .0;
        }
        match std::mem::take(&mut *state) {
            State::Done(told) => Some(told),
            _ => None,
        }
    }

    /// The kernel begins to say it.
    pub fn begin(&self) {
        let mut state = locked(&self.state);
        if !matches!(*state, State::Idle) {
            *state = State::Telling(Told::default());
        }
    }

    pub fn process(&self, process: Process) {
        if let State::Telling(told) = &mut *locked(&self.state) {
            told.processes.push(process);
        }
    }

    /// The kernel said all of it.
    pub fn end(&self, figures: &[u64]) {
        let mut state = locked(&self.state);
        if let State::Telling(told) = &mut *state {
            told.figures = Figures::from_words(figures);
            *state = State::Done(std::mem::take(told));
            self.done.notify_all();
        }
    }
}
