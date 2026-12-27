//! Threads of a guest process that make calls to the host's kernel for the kernel's process, and
//! nothing else.
//!
//! The guest's code runs in the same addresses as these threads, and may write whatever the
//! process may write. So such a thread uses no memory it could write: it has no stack, holds off
//! every signal, and keeps what it needs in registers, which no other thread reaches. The kernel's
//! process writes what it is to do into a page that the guest process has mapped for reading alone,
//! and the thread answers from its registers.
//!
//! - **An order** is a call's number and its six arguments. The kernel's process writes one or
//!   several into the page, then counts the page's first word, the turn, up by one and wakes the
//!   thread, which waits on that word. The thread carries them out in turn, up to the first that
//!   fails.
//! - **A thread that is woken before its orders are there** waits awake for them, for as long as the
//!   page says ([`AWAKE`]), and then sleeps again. A guest thread wakes it so when it asks for
//!   something that ends in an order ([`turn_at`]): it wakes while the kernel works on the answer,
//!   and not after. When that takes longer than the thread waits awake, as when another process gives a
//!   page first, the kernel's process wakes it once more as the order is near ([`Errands::rouse`]).
//!   Nothing but a wake has it do that, and what it may do is only in the page.
//! - **The answer** is what the last call it made returned. The thread says it with the length of a
//!   write to a pipe that keeps each write apart (`O_DIRECT`), and of a second one for a value that
//!   is neither small nor an error; the bytes themselves are the page's, and mean nothing. So a
//!   result is in no memory between the call and the pipe. A value of [`LARGE`] and more, which an
//!   address is, is only said to be one. The kernel's process looks for the answer for as long as a
//!   side of a channel does before it sleeps. The pipe ends with the process, which the kernel's
//!   process hears at once instead of an answer.
//! - **An errand that nobody waits for** ([`Errands::leave`]) has the thread ring a bell after its
//!   answer, which the kernel's process reads before the next errand. Where only a failure is news, it
//!   rings for that alone ([`Errands::leave_quietly`]).
//! - **Which call failed** the thread says when it is asked next, which is what no order at all
//!   means: how many were left. So an error costs no more than any answer, and what cannot be mended is
//!   still told by its call ([`Errands::named`]).
//! - **A descriptor** goes over a Unix socket. The message that the thread's recvmsg() or sendmsg()
//!   names is in the page too ([`Errands::take`], [`Errands::give`]).
//! - **A new thread** of the guest is made by an order too (`clone` with a stack of its own). It
//!   begins in the same instructions, and takes the filters that are written behind the page
//!   ([`Errands::filters`]) before it touches its stack, so it runs nothing that the guest's code
//!   could have written before it has them. It has the filters of the thread that makes it from its
//!   first instruction on, so that one takes what is long in them ([`dsx_syscall::pass::filters`]). Such
//!   a thread marks what the guest's threads may do as well when it is marked
//!   ([`dsx_syscall::pass::marked`]).
//!
//! What this rests on is that only these threads may map, unmap or protect memory, or end up with
//! more of a descriptor table than they were given: the filter of the guest's threads
//! ([`dsx_syscall::pass`]) says which calls those may make.

#[cfg(target_arch = "aarch64")]
#[path = "errands.linuxArm64.rs"]
mod steps;
#[cfg(target_arch = "x86_64")]
#[path = "errands.linuxX64.rs"]
mod steps;

use dsx_syscall::pass::Instruction;
use dsx_syscall::Channel;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{fence, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const PAGE: usize = 4096;

/// The pages a thread reads: the orders, then the new threads' filters.
pub const PAGES_LEN: usize = 4 * PAGE;

/// How long a thread that was woken waits awake for its orders, and the kernel's process for what came
/// of them: as long as a guest thread does for its answer.
pub const AWAKE: Duration = Channel::SPIN;
/// More than the processor's counter goes on in that time, however fast it is.
const AWAKE_MOST: u64 = 1 << 18;

/// Where the parts of the pages are: the turn, how many orders there are, how far the processor's
/// counter goes on in [`AWAKE`], the bell to ring once they are carried out (0 for none), what is
/// written to it, the bell to ring once one of them failed, the orders, each in 64 bytes, and the
/// messages a descriptor goes with.
const TURN: usize = 0;
const COUNT: usize = 8;
const AWAKE_FOR: usize = 16;
const RINGS: usize = 24;
const RING: usize = 32;
const FAILS: usize = 40;
const ORDERS: usize = 64;
const ORDER: usize = 64;
/// How many orders the page holds.
pub const ORDERS_MOST: usize = (TAKING - ORDERS) / ORDER;
/// How many wait at most for the next errand: [`Errands::part`] has room for its own.
const ORDERS_KEPT: usize = ORDERS_MOST - 3;
/// The message of [`Errands::take`]: only its `struct msghdr`.
const TAKING: usize = GIVING - 64;
/// The message of [`Errands::give`]: its `struct msghdr`, the one part it has, and the control
/// message with the descriptor.
const GIVING: usize = PAGE - 128;
const GIVING_PART: usize = GIVING + 64;
const GIVING_CONTROL: usize = GIVING + 80;

/// How many bytes the control message of one descriptor takes (`CMSG_SPACE(4)`), and where in it the
/// descriptor's number is.
pub const CONTROL_LEN: usize = 24;
const CONTROL_NUMBER: u64 = 16;

/// Where what a new thread needs is: how many filters, where it goes on, for each filter what
/// seccomp() is told of it (`struct sock_fprog`), and the filters themselves.
const FILTERS: usize = PAGE;
const ENTRY: usize = PAGE + 8;
const PROGRAMS: usize = PAGE + 16;
/// The most filters a new thread takes.
pub const FILTERS_MOST: usize = 3;
/// What seccomp() is told of the filter of the thread that makes them, if it has one.
const MAKERS: usize = PROGRAMS + FILTERS_MOST * PROGRAM;
const INSTRUCTIONS: usize = MAKERS + PROGRAM;
const PROGRAM: usize = 16;

/// How a result is said: this much is added, so that an error is a small number too, and what is not
/// below [`SAID_MOST`] then is 0. The host's kernel has no error of a greater number to say.
const ERRORS: u64 = 1024;
const SAID_MOST: u64 = 1 << 23;
/// The first write has the lower bits, and this one when another follows with the rest.
const FIRST_BITS: u32 = 11;
const FOLLOWED: u64 = 1 << FIRST_BITS;

/// The first result that is only said to be large.
pub const LARGE: u64 = SAID_MOST - ERRORS;

/// What a new thread's code is called with: the top of its stack.
pub type Begins = unsafe extern "C" fn(stack: u64) -> !;

extern "C" {
    /// The instructions of such a thread, each processor's in its own file.
    fn dsx_errands(page: u64, turn: u32, pipe: u64) -> !;
}

fn checked(value: libc::c_long) -> Result<libc::c_long> {
    if value < 0 {
        return Err(Error::last_os_error());
    }
    Ok(value)
}

fn owned(made: libc::c_long) -> Result<OwnedFd> {
    let made = checked(made)?;
    // SAFETY: made by the call whose result this is, and the caller's own.
    Ok(unsafe { OwnedFd::from_raw_fd(made as RawFd) })
}

/// What a guest process is given for one such thread.
pub struct Theirs {
    /// The file of the pages.
    pub pages: OwnedFd,
    /// The end of the pipe the thread writes.
    pub answers: OwnedFd,
}

/// What such a thread was asked and what is not read yet.
#[derive(Default)]
struct Waiting {
    /// Orders written and not told yet.
    orders: usize,
    /// How many the thread was told whose answer nobody has read ([`Errands::leave`]).
    owed: usize,
    /// The call that failed last, until another errand is done.
    failed: Option<Failed>,
    /// The process is stopped, or about to be ([`Errands::end`]).
    over: bool,
}

/// A call that failed.
struct Failed {
    number: u64,
    arguments: [u64; 6],
    error: i32,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const NAMES: [(libc::c_long, &str); 16] = [
            (libc::SYS_mmap, "mmap"),
            (libc::SYS_mprotect, "mprotect"),
            (libc::SYS_mremap, "mremap"),
            (libc::SYS_madvise, "madvise"),
            (libc::SYS_pread64, "pread64"),
            (libc::SYS_pwrite64, "pwrite64"),
            (libc::SYS_dup3, "dup3"),
            (libc::SYS_close, "close"),
            (libc::SYS_close_range, "close_range"),
            (libc::SYS_recvmsg, "recvmsg"),
            (libc::SYS_sendmsg, "sendmsg"),
            (libc::SYS_socket, "socket"),
            (libc::SYS_clone, "clone"),
            (libc::SYS_prctl, "prctl"),
            (libc::SYS_getpid, "getpid"),
            (libc::SYS_gettid, "gettid"),
        ];
        match NAMES.iter().find(|name| name.0 as u64 == self.number) {
            Some((_, name)) => write!(f, "{name}(")?,
            None => write!(f, "call {}(", self.number)?,
        }
        for (index, argument) in self.arguments.iter().enumerate() {
            write!(f, "{}{argument:#x}", if index == 0 { "" } else { ", " })?;
        }
        write!(f, ")")
    }
}

/// One such thread, from the side of the kernel's process.
pub struct Errands {
    view: *mut u8,
    _file: OwnedFd,
    answers: OwnedFd,
    waiting: Mutex<Waiting>,
    /// When this was made, by the clock and by the processor's counter: what tells how fast that is.
    made: (Instant, u64),
}

// SAFETY: the view stays mapped for as long as the value lives, and is only written under the
// lock.
unsafe impl Send for Errands {}
// SAFETY: as above.
unsafe impl Sync for Errands {}

impl Errands {
    /// A thread's pages and its pipe, and what the process is given of them. The process starts the
    /// thread ([`begin`]) or becomes it ([`become_one`]).
    pub fn new() -> Result<(Self, Theirs)> {
        // SAFETY: the name ends in a zero byte; the flags are plain values.
        let file = owned(
            unsafe { libc::memfd_create(c"errands".as_ptr(), libc::MFD_CLOEXEC) } as libc::c_long,
        )?;
        // SAFETY: the descriptor is open.
        checked(
            unsafe { libc::ftruncate(file.as_raw_fd(), PAGES_LEN as libc::off_t) } as libc::c_long,
        )?;
        let mut ends = [0; 2];
        // SAFETY: `ends` has room for the two descriptors.
        checked(
            unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC | libc::O_DIRECT) }
                as libc::c_long,
        )?;
        // SAFETY: made just now, and this function's own.
        let (answers, theirs) =
            unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
        // This end alone does not wait in a read. Each end has its own setting.
        // SAFETY: the descriptor is open; the flags are plain values.
        checked(
            unsafe { libc::fcntl(answers.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }
                as libc::c_long,
        )?;
        // SAFETY: a new shared mapping of the file, wherever the host chooses.
        let view = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                PAGES_LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if view == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        let theirs = Theirs {
            pages: file.try_clone()?,
            answers: theirs,
        };
        let errands = Self {
            view: view.cast(),
            _file: file,
            answers,
            waiting: Mutex::default(),
            made: (Instant::now(), steps::counter()),
        };
        errands.put(RING, 1);
        Ok((errands, theirs))
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn put(&self, at: usize, value: u64) {
        assert!(at % 8 == 0 && at + 8 <= PAGES_LEN);
        // SAFETY: inside the view, aligned; the other side reads it only once it is told.
        unsafe { self.view.add(at).cast::<u64>().write_volatile(value) };
    }

    /// What [`Errands::put`] put there.
    fn got(&self, at: usize) -> u64 {
        assert!(at % 8 == 0 && at + 8 <= PAGES_LEN);
        // SAFETY: inside the view, aligned; only this side writes there.
        unsafe { self.view.add(at).cast::<u64>().read_volatile() }
    }

    /// Reads the answer that nobody waited for, if one is owed: the pages are the thread's until then.
    fn settle(&self, waiting: &mut Waiting) -> Result<()> {
        if waiting.over {
            return Err(ErrorKind::BrokenPipe.into());
        }
        self.owed(waiting).map(|_| ())
    }

    /// The answer that nobody waited for, 0 when none is owed.
    fn owed(&self, waiting: &mut Waiting) -> Result<u64> {
        match std::mem::take(&mut waiting.owed) {
            0 => Ok(0),
            count => self.heard(waiting, count),
        }
    }

    fn order(
        &self,
        waiting: &mut Waiting,
        number: libc::c_long,
        arguments: [u64; 6],
    ) -> Result<()> {
        self.settle(waiting)?;
        let at = ORDERS + waiting.orders * ORDER;
        self.put(at, number as u64);
        for (index, argument) in arguments.into_iter().enumerate() {
            self.put(at + 8 + index * 8, argument);
        }
        waiting.orders += 1;
        Ok(())
    }

    /// Has the thread carry out the orders that wait and returns what the last it made returned.
    fn tell(&self, waiting: &mut Waiting) -> Result<u64> {
        self.settle(waiting)?;
        match std::mem::take(&mut waiting.orders) {
            0 => Ok(0),
            count => {
                self.wake(count, [0, 0]);
                self.heard(waiting, count)
            }
        }
    }

    /// What came of the `count` orders that the thread was told last, which are in the page still.
    fn heard(&self, waiting: &mut Waiting, count: usize) -> Result<u64> {
        waiting.failed = None;
        let answer = self.answer();
        let Some(error) = (answer.as_ref().err()).and_then(|error| error.raw_os_error()) else {
            return answer;
        };
        let left = match count {
            1 => 1,
            _ => {
                self.wake(0, [0, 0]);
                self.answer()? as usize
            }
        };
        if let Some(index) = count.checked_sub(left) {
            let at = ORDERS + index * ORDER;
            waiting.failed = Some(Failed {
                number: self.got(at),
                arguments: std::array::from_fn(|index| self.got(at + 8 + index * 8)),
                error,
            });
        }
        answer
    }

    /// The call that `error` is of, with its arguments, if it is what came of the last errand.
    pub fn named(&self, error: &Error) -> Option<String> {
        let waiting = self.waiting();
        let failed = waiting.failed.as_ref()?;
        (error.raw_os_error() == Some(failed.error)).then(|| failed.to_string())
    }

    /// Has the thread carry out `count` orders, or say how many were left when one failed last if that is
    /// 0, and then ring the first bell when it did all, and the
    /// second when one failed, unless that is 0.
    fn wake(&self, count: usize, [done, failed]: [u64; 2]) {
        self.put(COUNT, count as u64);
        self.put(RINGS, done);
        self.put(FAILS, failed);
        let turn = self.turn();
        if turn.load(Ordering::Relaxed) == 0 {
            // A process was started since this was made: long enough to tell.
            let (clock, counter) = self.made;
            let went = u128::from(steps::counter().wrapping_sub(counter));
            let awake = went * AWAKE.as_nanos() / clock.elapsed().as_nanos().max(1);
            self.put(AWAKE_FOR, awake.min(u128::from(AWAKE_MOST)) as u64);
        }
        turn.fetch_add(1, Ordering::Release);
        self.rouse();
    }

    fn turn(&self) -> &AtomicU32 {
        // SAFETY: the word is the view's, and only this side writes it.
        unsafe { &*self.view.add(TURN).cast::<AtomicU32>() }
    }

    /// Wakes the thread if it sleeps. Without orders it waits awake for them for a moment ([`AWAKE`]),
    /// so whoever will have some that soon wakes it ahead. This waits for nothing. Whether it slept.
    pub fn rouse(&self) -> bool {
        // The shared kind: two processes map the word.
        // SAFETY: the word is mapped for as long as `self` lives; the call only wakes.
        let woken = unsafe {
            libc::syscall(
                libc::SYS_futex,
                self.turn().as_ptr(),
                libc::FUTEX_WAKE,
                1,
                std::ptr::null::<libc::timespec>(),
            )
        };
        woken > 0
    }

    /// Waits for what the thread says of the orders it was told.
    fn answer(&self) -> Result<u64> {
        let first = self.length()?;
        let said = match first & FOLLOWED {
            0 => first,
            _ => (first & !FOLLOWED) | self.length()? << FIRST_BITS,
        };
        match said {
            0 => Ok(LARGE),
            error @ 1..ERRORS => Err(Error::from_raw_os_error((ERRORS - error) as i32)),
            value => Ok(value - ERRORS),
        }
    }

    /// One length the thread said, less the byte that every write has.
    fn length(&self) -> Result<u64> {
        let mut bytes = [std::mem::MaybeUninit::<u8>::uninit(); PAGE];
        let start = Instant::now();
        loop {
            // SAFETY: room for as many bytes as said, which nothing reads.
            let read = unsafe {
                libc::read(
                    self.answers.as_raw_fd(),
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                )
            };
            match read {
                1.. => return Ok(read as u64 - 1),
                0 => return Err(ErrorKind::BrokenPipe.into()),
                _ => {
                    let error = Error::last_os_error();
                    match error.kind() {
                        ErrorKind::Interrupted => {}
                        ErrorKind::WouldBlock if start.elapsed() < AWAKE => {
                            std::hint::spin_loop();
                        }
                        // Whatever ended the wait, the next read says.
                        ErrorKind::WouldBlock if !cfg!(feature = "settle-dump") => {
                            self.said(-1);
                        }
                        ErrorKind::WouldBlock => {
                            if !self.said(10_000) {
                                self.say_late();
                            }
                        }
                        _ => return Err(error),
                    }
                }
            }
        }
    }

    /// Says what the thread was told that it has not answered, for whoever looks why the kernel waits.
    fn say_late(&self) {
        let told = Failed {
            number: self.got(ORDERS),
            arguments: std::array::from_fn(|index| self.got(ORDERS + 8 + index * 8)),
            error: 0,
        };
        eprintln!(
            "a guest process's own thread has not answered for 10 s: told to make {} call(s), {told} first",
            self.got(COUNT)
        );
    }

    /// Whether there is an answer to read, or the pipe has ended. It waits `most` milliseconds for
    /// that, or as long as it takes for -1.
    pub(crate) fn said(&self, most: libc::c_int) -> bool {
        let mut waits = libc::pollfd {
            fd: self.answers.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one entry, which lives for the call.
        unsafe { libc::poll(&mut waits, 1, most) > 0 }
    }

    /// Has the thread make this call, after those that wait, and returns what it returned:
    /// [`LARGE`] for that and more. When one that waited failed, this one is not made, and the
    /// error is that one's.
    pub fn call(&self, number: libc::c_long, arguments: [u64; 6]) -> Result<u64> {
        let mut waiting = self.waiting();
        self.order(&mut waiting, number, arguments)?;
        self.tell(&mut waiting)
    }

    /// Has the thread make this call before the next one that is asked for with
    /// [`Errands::call`], or by [`Errands::done`]. An error here is one of those that waited, for
    /// which there was no room any more.
    pub fn later(&self, number: libc::c_long, arguments: [u64; 6]) -> Result<()> {
        let mut waiting = self.waiting();
        self.order(&mut waiting, number, arguments)?;
        if waiting.orders >= ORDERS_KEPT {
            self.tell(&mut waiting)?;
        }
        Ok(())
    }

    /// Has the thread make every call that waits.
    pub fn done(&self) -> Result<()> {
        self.tell(&mut self.waiting()).map(|_| ())
    }

    /// Has the thread make every call that waits, and does not wait for it. The thread rings `bell`, a
    /// descriptor it has, once they are made. An error of theirs is what the next errand returns. When
    /// that comes first, the bell may stay silent.
    pub fn leave(&self, bell: u64) {
        self.leave_with([bell; 2]);
    }

    /// As [`Errands::leave`], but the bell rings only when a call failed.
    pub fn leave_quietly(&self, bell: u64) {
        self.leave_with([0, bell]);
    }

    fn leave_with(&self, bells: [u64; 2]) {
        let mut waiting = self.waiting();
        let count = std::mem::take(&mut waiting.orders);
        if count > 0 {
            self.wake(count, bells);
            waiting.owed = count;
        }
    }

    /// What the last call returned that was left ([`Errands::leave`]), 0 when nobody left one. It waits
    /// for that.
    pub fn left(&self) -> Result<u64> {
        let mut waiting = self.waiting();
        if waiting.over {
            return Err(ErrorKind::BrokenPipe.into());
        }
        self.owed(&mut waiting)
    }

    /// Has the thread make every call that waits, and none after them: every errand from here on fails
    /// as those of a process that is gone do.
    pub fn end(&self) {
        let mut waiting = self.waiting();
        // What fails now is not asked for again.
        let _ = self.tell(&mut waiting);
        waiting.over = true;
    }

    /// As [`Errands::end`], but with one errand more, which nobody waits for: a second process that has
    /// this one's memory, and stays when this one is killed. The thread rings `bell` once it is there.
    /// [`Errands::parted`] says which it is.
    ///
    /// The second process is a child of this one's parent. It runs these same instructions with the same
    /// registers and does nothing any more, while the thread that made it waits for it (`CLONE_VFORK`) and
    /// so is told nothing either: only one of them reads the pages. It ends with its parent. One whose
    /// parent ended before it could say so finds nobody at the pipe, and ends too.
    pub fn part(&self, bell: u64) {
        let mut waiting = self.waiting();
        // What fails now is not asked for again, and keeps nothing after it from being made.
        let _ = self.tell(&mut waiting);
        let flags = (libc::CLONE_VM | libc::CLONE_VFORK | libc::CLONE_PARENT) as u64;
        let ends = [libc::PR_SET_PDEATHSIG as u64, libc::SIGKILL as u64];
        // The new process carries out what comes after the call that made it.
        let orders = [
            (libc::SYS_clone, [flags, 0]),
            (libc::SYS_prctl, ends),
            (libc::SYS_getpid, [0; 2]),
        ];
        let told = (orders.into_iter())
            .try_for_each(|(call, [a, b])| self.order(&mut waiting, call, [a, b, 0, 0, 0, 0]));
        if told.is_ok() {
            let count = std::mem::take(&mut waiting.orders);
            self.wake(count, [bell; 2]);
            waiting.owed = count;
        }
        waiting.over = true;
    }

    /// The process that [`Errands::part`] made, once: `None` when that was said already or was not asked
    /// for, or, unless `waits`, is not there yet. An error is that there is none.
    pub fn parted(&self, waits: bool) -> Option<Result<libc::pid_t>> {
        let mut waiting = self.waiting();
        if !waiting.over || waiting.owed == 0 || !(waits || self.said(0)) {
            return None;
        }
        waiting.owed = 0;
        Some(self.answer().map(|pid| pid as libc::pid_t))
    }

    /// Whether the thread has done all it was told, or is gone. The next errand waits for no earlier
    /// one then.
    pub fn idle(&self) -> bool {
        self.waiting().owed == 0 || self.said(0)
    }

    /// As [`Errands::idle`]. When it is not, the thread rings `bell` once it is, however it was left.
    pub fn idle_or_rings(&self, bell: u64) -> bool {
        let waiting = self.waiting();
        if waiting.owed == 0 {
            return true;
        }
        self.put(RINGS, bell);
        self.put(FAILS, bell);
        // The thread answers, and then looks for its bell: either its answer is here, or it sees this.
        fence(Ordering::SeqCst);
        self.said(0)
    }

    /// Writes the `struct msghdr` at `at`, with `parts` parts at `part` and its control message at
    /// `control`.
    fn message(&self, at: usize, [part, parts]: [u64; 2], control: u64) {
        let words = [0, 0, part, parts, control, CONTROL_LEN as u64, 0];
        for (index, word) in words.into_iter().enumerate() {
            self.put(at + index * 8, word);
        }
    }

    /// Has the thread take the descriptor that waits at its `socket` and returns where the process
    /// was told its number, an `int`: in the [`CONTROL_LEN`] bytes at `control`, which the process may
    /// write. So what is there is no more than a hint. `pages_at` is where the process has the pages.
    ///
    /// The host's kernel gives the descriptor the lowest free number of the thread's table. It writes
    /// the message back last, which it cannot do in these pages: that error says that the rest was
    /// done.
    pub fn take(&self, socket: RawFd, pages_at: u64, control: u64) -> Result<u64> {
        // An error of a call before this one is not to be taken for that.
        self.done()?;
        self.message(TAKING, [0, 0], control);
        let flags = (libc::MSG_CMSG_CLOEXEC | libc::MSG_DONTWAIT) as u64;
        let message = pages_at + TAKING as u64;
        match self.call(libc::SYS_recvmsg, [socket as u64, message, flags, 0, 0, 0]) {
            Err(error) if error.raw_os_error() == Some(libc::EFAULT) => {
                Ok(control + CONTROL_NUMBER)
            }
            Err(error) => Err(error),
            Ok(_) => Err(Error::other("the process may write its orders")),
        }
    }

    /// Has the thread send its descriptor `number` over its `socket`, with one byte.
    pub fn give(&self, socket: RawFd, pages_at: u64, number: RawFd) -> Result<()> {
        // The thread may still read the pages for an errand that nobody waited for.
        self.done()?;
        let at = |place: usize| pages_at + place as u64;
        self.message(GIVING, [at(GIVING_PART), 1], at(GIVING_CONTROL));
        self.put(GIVING_PART, pages_at);
        self.put(GIVING_PART + 8, 1);
        // `struct cmsghdr`: how long it is, what it carries, and that.
        self.put(GIVING_CONTROL, CONTROL_NUMBER + 4);
        let kind = libc::SOL_SOCKET as u64 | (libc::SCM_RIGHTS as u64) << 32;
        self.put(GIVING_CONTROL + 8, kind);
        self.put(GIVING_CONTROL + 16, number as u64);
        let flags = (libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT) as u64;
        self.call(
            libc::SYS_sendmsg,
            [socket as u64, at(GIVING), flags, 0, 0, 0],
        )
        .map(|_| ())
    }

    /// Has every thread that an order makes from now on take `programs`, one after the other,
    /// before it does anything else. None may be on its way to its filters meanwhile. The thread
    /// itself takes `makers`, if that has instructions, as it becomes one that carries out orders
    /// ([`become_one`]). `pages_at` is where the process has the pages.
    pub fn filters(
        &self,
        makers: &[Instruction],
        programs: &[&[Instruction]],
        pages_at: u64,
    ) -> Result<()> {
        let _still = self.waiting();
        let mut told: Vec<(usize, &[Instruction])> = vec![(MAKERS, makers)];
        for (index, program) in programs.iter().enumerate() {
            told.push((PROGRAMS + index * PROGRAM, program));
        }
        let whole: usize = told.iter().map(|(_, program)| size_of_val(*program)).sum();
        if programs.len() > FILTERS_MOST || INSTRUCTIONS + whole > PAGES_LEN {
            return Err(ErrorKind::InvalidInput.into());
        }
        let mut at = INSTRUCTIONS;
        for (place, program) in told {
            let len = u16::try_from(program.len()).map_err(|_| ErrorKind::InvalidInput)?;
            self.put(place, u64::from(len));
            self.put(place + 8, pages_at + at as u64);
            // SAFETY: the room was checked above, and an instruction is plain values.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    program.as_ptr().cast::<u8>(),
                    self.view.add(at),
                    size_of_val(program),
                );
            }
            at += size_of_val(program);
        }
        self.put(FILTERS, programs.len() as u64);
        Ok(())
    }
}

impl Drop for Errands {
    fn drop(&mut self) {
        // SAFETY: the view is this value's own mapping.
        unsafe { libc::munmap(self.view.cast(), PAGES_LEN) };
    }
}

/// Maps the pages of `pages` at `place` of this process for reading alone, with `begins` as where
/// the threads go on that an order makes. In the guest process, before any of the guest's code
/// runs; the descriptor is closed then too.
///
/// # Safety
///
/// The [`PAGES_LEN`] bytes from `place` are the caller's to replace.
pub unsafe fn map(pages: &OwnedFd, place: u64, begins: Begins) -> Result<()> {
    let entry = (begins as usize as u64).to_ne_bytes();
    // SAFETY: the bytes live for the call.
    let wrote = checked(unsafe {
        libc::pwrite(
            pages.as_raw_fd(),
            entry.as_ptr().cast(),
            entry.len(),
            ENTRY as libc::off_t,
        )
    } as libc::c_long)?;
    if wrote != entry.len() as libc::c_long {
        return Err(ErrorKind::WriteZero.into());
    }
    // SAFETY: the caller's contract.
    let view = unsafe {
        libc::mmap(
            place as *mut libc::c_void,
            PAGES_LEN,
            libc::PROT_READ,
            libc::MAP_SHARED | libc::MAP_FIXED,
            pages.as_raw_fd(),
            0,
        )
    };
    if view == libc::MAP_FAILED {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// The word that the thread waits on whose pages are at `pages_at`: who wakes the thread there has it
/// wait awake for its orders for a moment ([`AWAKE`]).
pub const fn turn_at(pages_at: u64) -> u64 {
    pages_at + TURN as u64
}

/// Holds off every signal of the calling thread, and of the threads it makes from then on. The mask
/// it had.
pub fn hold_signals() -> libc::sigset_t {
    // SAFETY: both sets are this function's own, and any bytes are a set.
    unsafe {
        let (mut all, mut had) = (std::mem::zeroed(), std::mem::zeroed());
        libc::sigfillset(&mut all);
        libc::pthread_sigmask(libc::SIG_SETMASK, &all, &mut had);
        had
    }
}

/// Starts a thread of this process that carries out the orders in the pages at `page` and answers
/// over `answers`, and has a descriptor table of its own, which begins as a copy of the caller's.
/// Its id.
///
/// # Safety
///
/// Every signal is held off ([`hold_signals`]). The pages are mapped there ([`map`]) and the
/// descriptor is open in its table for as long as the thread runs.
pub unsafe fn begin(page: u64, answers: RawFd) -> Result<libc::pid_t> {
    let flags = libc::CLONE_VM
        | libc::CLONE_FS
        | libc::CLONE_SIGHAND
        | libc::CLONE_THREAD
        | libc::CLONE_SYSVSEM;
    // SAFETY: the caller's contract. The first order is turn 1.
    let made = unsafe { steps::begin(flags as u64, page, 0, answers) };
    if made < 0 {
        return Err(Error::from_raw_os_error(-made as i32));
    }
    Ok(made as libc::pid_t)
}

/// The calling thread carries out the orders in the pages at `page` from now on, under the filter that
/// is there for it ([`Errands::filters`]). It comes back only when it could not take that.
///
/// # Safety
///
/// As [`begin`], and nothing waits for the thread to come back. It may gain no privileges any more.
pub unsafe fn become_one(page: u64, answers: RawFd) -> Error {
    let makers = page + MAKERS as u64;
    // SAFETY: the pages are mapped, and the kernel's process wrote this before the process was started.
    if unsafe { (makers as *const u16).read_volatile() } != 0 {
        let mode = libc::SECCOMP_SET_MODE_FILTER;
        // SAFETY: the pages hold what the call reads.
        if unsafe { libc::syscall(libc::SYS_seccomp, mode, 0, makers) } != 0 {
            return Error::last_os_error();
        }
    }
    // SAFETY: the caller's contract.
    unsafe { dsx_errands(page, 0, answers as u64) }
}
