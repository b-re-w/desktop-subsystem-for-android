//! Where a guest process's time goes on Windows, for a kernel made to be tested (the feature
//! `settle-dump`): each thread says it when it ends. A build that ships reads no clock for it and
//! says nothing.

use dsx_memory::{Access, Attach, Memory};
use dsx_syscall::{Compartment, Request};
use std::cell::RefCell;
use std::io::Write;
use std::time::{Duration, Instant};

/// The time now, in a build that says where it goes.
pub fn clock() -> Option<Instant> {
    cfg!(feature = "settle-dump").then(Instant::now)
}

fn since(from: Option<Instant>) -> Duration {
    from.map_or(Duration::ZERO, |from| from.elapsed())
}

/// How often something was done, and the time it took together.
#[derive(Clone, Copy, Default)]
struct Count(u64, Duration);

impl Count {
    fn add(&mut self, from: Option<Instant>) {
        self.0 += 1;
        self.1 += since(from);
    }
}

impl std::fmt::Display for Count {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(to, "{} ({} us)", self.0, self.1.as_micros())
    }
}

/// What applying the kernel's changes was made of, for all threads of a process together. What
/// is in none of the compartment's calls is the process's own bookkeeping, its views and its
/// pages.
#[derive(Default)]
pub struct Applying {
    /// Passes that found changes, and the time in them.
    passes: Count,
    changes: u64,
    /// Every pass waits for the compartment and for the one lock first.
    waited: Count,
    attached: Count,
    detached: Count,
    settled: Count,
    released: Count,
}

impl Applying {
    /// A pass asked for the lock at `from` and had it at `to`.
    pub fn waited(&mut self, from: Option<Instant>, to: Option<Instant>) {
        self.waited.0 += 1;
        self.waited.1 += from.zip(to).map_or(Duration::ZERO, |(from, to)| to - from);
    }

    /// A pass that began at `from` applied `changes` changes through `to`.
    pub fn applied(&mut self, from: Option<Instant>, changes: u64, to: Timed<'_>) {
        if changes == 0 {
            return;
        }
        self.passes.add(from);
        self.changes += changes;
        let one = to.took.into_inner();
        for (all, one) in [
            (&mut self.attached, one[0]),
            (&mut self.detached, one[1]),
            (&mut self.settled, one[2]),
            (&mut self.released, one[3]),
        ] {
            all.0 += one.0;
            all.1 += one.1;
        }
    }
}

/// A compartment whose calls are counted.
pub struct Timed<'a> {
    to: &'a Compartment,
    took: RefCell<[Count; 4]>,
}

impl<'a> Timed<'a> {
    pub fn new(to: &'a Compartment) -> Self {
        Self {
            to,
            took: RefCell::default(),
        }
    }

    fn count<T>(&self, which: usize, call: impl FnOnce() -> T) -> T {
        let from = clock();
        let answer = call();
        self.took.borrow_mut()[which].add(from);
        answer
    }
}

impl Attach for Timed<'_> {
    type Error = <Compartment as Attach>::Error;

    unsafe fn attach(
        &self,
        guest: u64,
        memory: Memory,
        at: u64,
        len: u64,
        access: Access,
    ) -> Result<(), Self::Error> {
        // SAFETY: the caller's promise is passed on.
        self.count(0, || unsafe {
            Attach::attach(self.to, guest, memory, at, len, access)
        })
    }

    fn detach(&self, guest: u64, len: u64) -> Result<(), Self::Error> {
        self.count(1, || Attach::detach(self.to, guest, len))
    }

    fn settle(&self) -> Result<(), Self::Error> {
        self.count(2, || Attach::settle(self.to))
    }

    fn release(&self, memory: Memory) -> Result<(), Self::Error> {
        self.count(3, || Attach::release(self.to, memory))
    }
}

/// What a thread asked the kernel for.
#[derive(Clone, Copy)]
pub enum Asked {
    Call(u64),
    Touch,
    Other,
}

impl Asked {
    pub fn of(request: &Request) -> Self {
        match request {
            Request::Syscall(call) | Request::Broke { call, .. } => Asked::Call(call.number),
            Request::Memory { .. } => Asked::Touch,
            _ => Asked::Other,
        }
    }
}

/// Where one guest thread's time went: its own code, waiting for the kernel's answer to a system
/// call, to a touch of memory it had no page for, or to anything else, and applying the kernel's
/// changes to its address space.
pub struct Spent {
    started: Option<Instant>,
    calls: Count,
    touches: Count,
    other: Count,
    applied: Duration,
    code: Duration,
    /// How many times its code ran until it stopped, and the longest of those.
    runs: u64,
    longest_run: Duration,
    /// For each call number: how many and their time, and the longest one.
    numbers: Vec<(u64, Count, Duration)>,
}

impl Spent {
    pub fn new() -> Self {
        Spent {
            started: clock(),
            calls: Count::default(),
            touches: Count::default(),
            other: Count::default(),
            applied: Duration::ZERO,
            code: Duration::ZERO,
            runs: 0,
            longest_run: Duration::ZERO,
            numbers: Vec::new(),
        }
    }

    pub fn waited(&mut self, asked: Asked, from: Option<Instant>) {
        if from.is_none() {
            return;
        }
        let count = match asked {
            Asked::Call(number) => {
                let took = since(from);
                let known = self.numbers.iter().position(|one| one.0 == number);
                let place = known.unwrap_or_else(|| {
                    self.numbers
                        .push((number, Count::default(), Duration::ZERO));
                    self.numbers.len() - 1
                });
                let one = &mut self.numbers[place];
                one.1.add(from);
                one.2 = one.2.max(took);
                &mut self.calls
            }
            Asked::Touch => &mut self.touches,
            Asked::Other => &mut self.other,
        };
        count.add(from);
    }

    pub fn applied(&mut self, from: Option<Instant>) {
        self.applied += since(from);
    }

    pub fn ran(&mut self, from: Option<Instant>) {
        let ran = since(from);
        self.code += ran;
        self.runs += 1;
        self.longest_run = self.longest_run.max(ran);
    }

    /// One line, in one write: other processes write to the same console. `applying` is the
    /// process's so far, and `pieces` how many pieces of memory its compartment has.
    pub fn say(&mut self, applying: &Applying, pieces: usize) {
        // The calls that took longest in all, each as number x count = time (longest one).
        self.numbers.sort_by_key(|one| std::cmp::Reverse(one.1 .1));
        let longest = (self.numbers.iter().take(4))
            .map(|(number, all, one)| {
                format!(
                    "{number}x{}={}us(max {}us)",
                    all.0,
                    all.1.as_micros(),
                    one.as_micros()
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let line = format!(
            "guest thread of process {}: ended {} us after its start: {} calls ({} us waiting \
             for the kernel; by call number {longest}), {} touches ({} us), {} other ({} us), {} \
             us applying changes, {} us in its own code over {} runs (longest {} us); its process \
             so far: {} pieces, {} changes in {} passes, waited for the lock {}, attached {}, \
             detached {}, settled {}, released {}\n",
            std::process::id(),
            since(self.started).as_micros(),
            self.calls.0,
            self.calls.1.as_micros(),
            self.touches.0,
            self.touches.1.as_micros(),
            self.other.0,
            self.other.1.as_micros(),
            self.applied.as_micros(),
            self.code.as_micros(),
            self.runs,
            self.longest_run.as_micros(),
            pieces,
            applying.changes,
            applying.passes,
            applying.waited,
            applying.attached,
            applying.detached,
            applying.settled,
            applying.released,
        );
        // Nobody may listen any more; the thread ends all the same.
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
}
