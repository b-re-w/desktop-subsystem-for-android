//! How the host process of a guest process ends without cutting the kernel's work in it.
//!
//! The kernel's own code runs in the compartments of the guest's processes, and may hold a lock there
//! that every other process needs. So a process that is to end does this first, whoever wants its end:
//!
//! 1. No thread of it enters its compartment any more ([`Leaving::enters`]).
//! 2. Each thread that is in there is stopped. One in its program's code has nothing of the kernel's. One
//!    in the kernel's code hands its registers over, and the kernel's process goes on with them.
//! 3. When no thread has work of the kernel's left ([`Leaving::wait`]), the process ends itself.
//!
//! Until it is asked, nothing of its work stops. Nothing here waits for a time: each thread says that it
//! is out, and the last one lets the process go.
//!
//! One thread alone may be ended by something of the host's, with no word before and with the process left
//! there. The kernel's process hears of the end of each thread that enters the kernel's code
//! ([`crate::guests::Process::on_thread_end`]) and has the guest process look. Another thread there finds the
//! registers in the compartment and hands them over in the place of the one that is gone, and the process
//! leaves. When the thread was not in its compartment nobody knows what of the process it held, and the
//! process ends at once.
//!
//! A process may still end with no word before, as when a driver of the host's ends it. The kernel's
//! process hears of that end by its channels, and looks at each thread that ran the kernel's code there
//! ([`Work`]). Only when one was in the middle of it the kernel cannot go on: it may wait for that
//! thread's lock for ever, or read what is half written. The kernel's process then ends with
//! [`crate::exit_code::CUT`], by which the service starts the guest again.
//!
//! The kernel is told of every process that ended while its program had not ([`Unexpected`]), so that
//! the program's tasks end too, also those that sleep in the kernel's process.
//!
//! No part of this names a host. What a host has a process leave with is its own
//! ([`crate::guests::Process::leave`]).

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{compiler_fence, AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

#[cfg(windows)]
#[path = "ending.mingw.rs"]
pub(crate) mod host;

fn locked<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|held| held.into_inner())
}

/// Whether one thread is in its compartment, or has work of the kernel's there. It is out when made.
///
/// The thread writes it on every way in and out, with stores as any other: no processor waits for the
/// others then. Whoever has the process leave makes every thread's stores seen instead
/// ([`Leaving::begin`]).
#[derive(Default)]
pub struct Within(AtomicBool);

impl Within {
    pub fn is(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// The way of a process's threads out of the kernel's work, once the process is to end.
#[derive(Default)]
pub struct Leaving {
    asked: AtomicBool,
    out: Mutex<()>,
    told: Condvar,
}

impl Leaving {
    /// Whether the process is to end. A thread that leaves its program's code looks at this.
    pub fn asked(&self) -> bool {
        self.asked.load(Ordering::Acquire)
    }

    /// The calling thread, whose `within` is, is about to enter its compartment. `false` when it is not
    /// to: the process ends.
    pub fn enters(&self, within: &Within) -> bool {
        // Said before the look, also by the compiler. The processor may do the look first, and then who
        // asks sees this after its barrier: one of the two sees the other.
        within.0.store(true, Ordering::Relaxed);
        compiler_fence(Ordering::SeqCst);
        if self.asked() {
            self.is_out(within);
            return false;
        }
        true
    }

    /// The thread is out, and nothing of the kernel's is left to do for it here: the kernel's process
    /// has it.
    pub fn is_out(&self, within: &Within) {
        within.0.store(false, Ordering::Release);
        // As in `enters`.
        compiler_fence(Ordering::SeqCst);
        if self.asked() {
            // Whoever waits looked before this, or sees it.
            drop(locked(&self.out));
            self.told.notify_all();
        }
    }

    /// Has no thread enter from here on. The threads that are within are to be stopped after this.
    /// `false` when somebody asked before, who ends the process.
    ///
    /// `barrier` is the host's way to have every processor that runs a thread of this process go through a
    /// full barrier. After it each thread has seen that the process leaves as it looks, or what it wrote
    /// before its look is seen here.
    pub fn begin(&self, barrier: impl FnOnce()) -> bool {
        let first = !self.asked.swap(true, Ordering::SeqCst);
        barrier();
        first
    }

    /// Waits until none of `threads` is within any more.
    pub fn wait(&self, threads: &[Arc<Within>]) {
        let mut out = locked(&self.out);
        while threads.iter().any(|it| it.is()) {
            out = self.told.wait(out).unwrap_or_else(|held| held.into_inner());
        }
    }
}

/// What a thread that is gone left of the kernel's work in its compartment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// Nothing: its program's code ran, or none.
    None,
    /// Its registers are in the kernel's memory, and the kernel's process goes on with them.
    HandedOver,
    /// It was in the middle of it, and nobody has its registers.
    Cut,
}

impl Work {
    /// From the word in the kernel's memory that says where the thread is: `HOSTED_DOOR_USER` and those
    /// after it (`asm/door.h`). A thread whose calls never enter the kernel's code there has no such word.
    pub fn left(word: Option<u32>) -> Self {
        match word {
            None | Some(0) => Self::None,
            Some(2) => Self::HandedOver,
            Some(_) => Self::Cut,
        }
    }
}

/// The host process `process` of a guest process ended in the middle of the kernel's work, which nobody
/// can finish: ends the kernel's process, for the service to start the guest again.
pub fn cut(process: u32) -> ! {
    eprintln!(
        "the host process {process} of a guest process was ended without notice in the middle of the \
         kernel's work: the guest has to start again"
    );
    crate::ended::end(crate::exit_code::CUT.into())
}

/// Whether whoever runs the kernel's program starts the guest again at once, as the program ended with `code`:
/// the kernel's work was cut ([`cut`]). `was_up` says whether that guest had come up. One that did not is not
/// started again by itself, so a guest that is cut each time as it starts does not start over and over.
pub fn starts_again(code: Option<i32>, was_up: bool) -> bool {
    was_up && code == Some(crate::exit_code::CUT.into())
}

/// The host processes that ended while the kernel still had their programs.
#[derive(Default)]
pub struct Unexpected {
    held: Mutex<Processes>,
    told: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

#[derive(Default)]
struct Processes {
    /// Those that the kernel has, by the host's number, each with what tells of its end.
    there: BTreeMap<u32, u64>,
    made: u64,
    /// Those that are gone, for the kernel to ask for, the first one first.
    gone: VecDeque<u32>,
}

impl Unexpected {
    /// What is called when a process is gone that the kernel still has. Once, before any starts.
    pub fn tell(&self, told: Box<dyn Fn() + Send + Sync>) {
        let _ = self.told.set(told);
    }

    /// The kernel has the process `process` from now on. What this returns is to go when the process
    /// has ended ([`crate::guests::Process::keep`]).
    pub fn begins(self: &Arc<Self>, process: u32) -> Box<dyn Send + Sync> {
        let mut held = locked(&self.held);
        held.made += 1;
        let number = held.made;
        held.there.insert(process, number);
        Box::new(End {
            of: self.clone(),
            process,
            number,
        })
    }

    /// The kernel is done with the process, whose end is nothing to tell of.
    pub fn over(&self, process: u32) {
        locked(&self.held).there.remove(&process);
    }

    /// The next process that is gone and that the kernel was not told of.
    pub fn next(&self) -> Option<u32> {
        locked(&self.held).gone.pop_front()
    }
}

struct End {
    of: Arc<Unexpected>,
    process: u32,
    number: u64,
}

impl Drop for End {
    fn drop(&mut self) {
        {
            let mut held = locked(&self.of.held);
            // The host may have given the number to another process by now.
            if held.there.get(&self.process) != Some(&self.number) {
                return;
            }
            held.there.remove(&self.process);
            held.gone.push_back(self.process);
        }
        if let Some(told) = self.of.told.get() {
            told();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    #[test]
    fn x_fr35_a_process_ends_once_each_thread_is_out_and_none_enters_again() {
        let leaving = Arc::new(Leaving::default());
        let (one, two) = (Arc::new(Within::default()), Arc::new(Within::default()));
        assert!(leaving.enters(&one) && leaving.enters(&two));
        leaving.is_out(&one);
        // One thread does all of this: it sees its own stores.
        assert!(leaving.begin(|| ()));
        assert!(!leaving.begin(|| ()), "two end the process");
        assert!(!leaving.enters(&one), "a thread went in again");
        assert!(!one.is());
        let (tell, told) = mpsc::channel();
        let waiter = {
            let (leaving, threads) = (leaving.clone(), [one, two.clone()]);
            std::thread::spawn(move || {
                leaving.wait(&threads);
                tell.send(threads.iter().any(|it| it.is())).unwrap();
            })
        };
        assert!(told.try_recv().is_err(), "it went with a thread within");
        leaving.is_out(&two);
        assert_eq!(told.recv(), Ok(false));
        waiter.join().unwrap();
    }

    #[test]
    fn x_fr35_only_work_that_nobody_has_the_registers_of_is_cut() {
        assert_eq!(Work::left(None), Work::None);
        assert_eq!(Work::left(Some(0)), Work::None);
        assert_eq!(Work::left(Some(1)), Work::Cut);
        assert_eq!(Work::left(Some(2)), Work::HandedOver);
        // The kernel's own words for the three.
        let header = include_str!("../kernel/linux/arch/hosted/include/asm/door.h");
        for (name, word) in [("USER", 0), ("INSIDE", 1), ("OUTSIDE", 2)] {
            assert!(header.contains(&format!("#define HOSTED_DOOR_{name}\t{word}")));
        }
    }

    #[test]
    fn x_fr35_only_a_guest_that_was_cut_after_it_came_up_starts_again() {
        let cut = Some(crate::exit_code::CUT.into());
        assert!(starts_again(cut, true));
        assert!(!starts_again(cut, false));
        for code in [
            Some(0),
            Some(1),
            Some(crate::exit_code::PANICKED.into()),
            None,
        ] {
            assert!(!starts_again(code, true), "{code:?}");
        }
    }

    #[test]
    fn x_fr35_the_kernel_hears_of_each_process_that_went_before_its_program() {
        let ends = Arc::new(Unexpected::default());
        let count = Arc::new(AtomicUsize::new(0));
        let counts = count.clone();
        ends.tell(Box::new(move || {
            counts.fetch_add(1, Ordering::SeqCst);
        }));
        let (gone, done, first) = (ends.begins(1), ends.begins(2), ends.begins(3));
        ends.over(2);
        drop(done);
        assert_eq!((count.load(Ordering::SeqCst), ends.next()), (0, None));
        drop(gone);
        // The host gave the number to another before the end of the first was heard.
        let second = ends.begins(3);
        drop(first);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        drop(second);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert_eq!(
            (ends.next(), ends.next(), ends.next()),
            (Some(1), Some(3), None)
        );
    }
}
