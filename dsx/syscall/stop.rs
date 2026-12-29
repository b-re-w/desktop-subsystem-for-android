//! The way the kernel's process asks a guest process to stop some of its threads.
//!
//! A thread whose code runs is not waiting on its channel, so the kernel cannot reach it
//! there, and only the process that holds a compartment can make a thread leave it
//! ([`crate::Compartment::stop`]). Each guest process therefore has one line of this kind:
//! memory that both processes map, with a mark for every place a thread can run in, and one
//! wake-up. The kernel's side marks a place and wakes the process; one thread of the process
//! sleeps on the line and stops the threads in the marked places. The stopped thread then
//! says so on its own channel, where the kernel tells it what to do.
//!
//! The line has one mark more, for the process as a whole: that it apply what the kernel queued
//! for it ([`Stops::apply`]). A process whose threads all wait has it so at once, and the
//! kernel's side does not wait for it.
//!
//! Another mark has the process finish what its threads do of the kernel's work and end
//! ([`Stops::leave`]).
//!
//! Until something is asked, nothing runs on either side: the process's thread sleeps, and the
//! kernel's side holds no thread for the line at all.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[cfg(windows)]
#[path = "stop.mingw.rs"]
mod host;
#[cfg(target_os = "macos")]
#[path = "stop.macos.rs"]
mod host;

/// How many places a line has marks for. No compartment has more places than this.
pub const PLACES: usize = 4096;
const WORDS: usize = PLACES / 64;
#[cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "macos", target_arch = "aarch64")
))]
const _: () = assert!(crate::Compartment::MAX_THREADS <= PLACES);

/// What both processes map. A fresh mapping is all zeroes: nothing asked, nobody asleep.
#[repr(C, align(64))]
pub(crate) struct Marks {
    asked: [AtomicU64; WORDS],
    asleep: AtomicU32,
    apply: AtomicU32,
    leave: AtomicU32,
    lost: AtomicU32,
    guard: AtomicU32,
}

/// What the kernel's side asked for since the last time ([`Stops::next`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asked {
    /// The places that a stop was asked for, each once.
    pub places: Places,
    /// The process is to apply what is queued for it.
    pub apply: bool,
    /// The process is to end, with none of the kernel's work left in it.
    pub leave: bool,
    /// A thread of the process may have been ended by something of the host's.
    pub lost: bool,
}

/// One end of a guest process's line of stops. The same type serves both ends: the kernel's
/// side uses [`Stops::stop`], the process's side [`Stops::next`].
pub struct Stops {
    shared: host::Shared,
}

impl Stops {
    /// Makes a line.
    pub fn create() -> std::io::Result<Self> {
        Ok(Self {
            shared: host::Shared::create()?,
        })
    }

    /// This process's handles of the line. Another process opens the line's other end from
    /// handles of its own to the same two things, which whoever started it gives it.
    pub fn handles(&self) -> [usize; 2] {
        self.shared.handles()
    }

    /// Opens a line from the handles its maker gave.
    ///
    /// # Safety
    ///
    /// `handles` are this process's own handles of a line, from [`Stops::handles`] of the
    /// process that made it, and nothing else uses or closes them.
    pub unsafe fn open(handles: [usize; 2]) -> std::io::Result<Self> {
        Ok(Self {
            // SAFETY: the caller's contract.
            shared: unsafe { host::Shared::open(handles)? },
        })
    }

    /// Asks that the thread in `place` stop. It costs a call into the host only when the
    /// process's side sleeps. A place the line has no mark for is nobody's.
    pub fn stop(&self, place: usize) {
        let marks = self.shared.marks();
        let Some(word) = marks.asked.get(place / 64) else {
            return;
        };
        word.fetch_or(1 << (place % 64), Ordering::SeqCst);
        self.asked();
    }

    /// Asks that the process apply what the kernel's side queued before this call. Asked more than
    /// once before the process gets to it, it does so once.
    pub fn apply(&self) {
        self.shared.marks().apply.store(1, Ordering::SeqCst);
        self.asked();
    }

    /// Asks that the process finish the kernel's work in it and end.
    pub fn leave(&self) {
        self.shared.marks().leave.store(1, Ordering::SeqCst);
        self.asked();
    }

    /// Has the loads of each thread's code wait for the stores before them from its next run on, or, for the
    /// process's next program, not any more. Nobody is woken: the process looks before each run.
    pub fn guard(&self, on: bool) {
        self.shared.marks().guard.store(on.into(), Ordering::SeqCst);
    }

    /// Whether that is so now.
    pub fn guarded(&self) -> bool {
        self.shared.marks().guard.load(Ordering::Relaxed) != 0
    }

    /// Says that a thread of the process ended, which it may not know of.
    pub fn lost(&self) {
        self.shared.marks().lost.store(1, Ordering::SeqCst);
        self.asked();
    }

    /// Wakes the process's side if it sleeps, after a mark was set.
    fn asked(&self) {
        if self.shared.marks().asleep.swap(0, Ordering::SeqCst) == 1 {
            self.shared.wake();
        }
    }

    /// Waits until something is asked and returns what was asked since the last time.
    pub fn next(&self) -> Asked {
        let marks = self.shared.marks();
        loop {
            let places = Places(std::array::from_fn(|word| {
                // Most words have no mark, and to look costs less than to take.
                match marks.asked[word].load(Ordering::SeqCst) {
                    0 => 0,
                    _ => marks.asked[word].swap(0, Ordering::SeqCst),
                }
            }));
            let apply = marks.apply.swap(0, Ordering::SeqCst) != 0;
            let leave = marks.leave.swap(0, Ordering::SeqCst) != 0;
            let lost = marks.lost.swap(0, Ordering::SeqCst) != 0;
            if apply || leave || lost || places.0.iter().any(|&word| word != 0) {
                return Asked {
                    places,
                    apply,
                    leave,
                    lost,
                };
            }
            // The kernel's side sets a mark and then reads this flag; this side sets the flag
            // and then reads the marks. One of the two always sees the other.
            marks.asleep.store(1, Ordering::SeqCst);
            if marks.apply.load(Ordering::SeqCst) != 0
                || marks.leave.load(Ordering::SeqCst) != 0
                || marks.lost.load(Ordering::SeqCst) != 0
                || (marks.asked.iter()).any(|word| word.load(Ordering::SeqCst) != 0)
            {
                marks.asleep.store(0, Ordering::SeqCst);
                continue;
            }
            self.shared.sleep();
        }
    }
}

/// The places a stop was asked for, from the lowest up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Places([u64; WORDS]);

impl Iterator for Places {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let (index, word) = self
            .0
            .iter_mut()
            .enumerate()
            .find(|(_, word)| **word != 0)?;
        let bit = word.trailing_zeros() as usize;
        *word &= *word - 1;
        Some(index * 64 + bit)
    }
}
