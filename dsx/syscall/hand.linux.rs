//! A guest thread hands over to the kernel's side of its channel with one call of the host's, which wakes
//! that side on the same processor and has the thread sleep (`SECCOMP_RET_USER_NOTIF` with
//! `SECCOMP_USER_NOTIF_FD_SYNC_WAKE_UP`, Linux 6.6). With a futex the thread wakes the other side on some
//! processor that has to come out of its rest first, and waits awake on its own meanwhile.
//!
//! Each guest thread has a filter of its own for this, behind those that say which calls it may make: one
//! call that does nothing by itself ([`over`]) stops, and the thread's listener is told. The kernel's process has
//! the listener, and nobody else ([`Listener`]). What the two say to each other is in the channel all the
//! same, and is looked at there: this call only says that somebody is to look, and its end that the thread is to.
//! So a call that is told of too late, or for nothing, changes nothing, and a thread that a call of its is not
//! told of waits as it did before, by the futex.
//!
//! The thread must never be left in the call, nor the kernel's side asleep with nobody to wake it. So a thread that
//! finds that side asleep makes the call once for it, always, and leaves a mark by which the kernel's side knows that
//! one is to come, until it was heard of. The thread is let out by its answer, or, where another thread of its
//! process gives that, before it. Where nobody waits near the thread when the call comes, the host says so on the
//! loop that hears everything else ([`Later`]).

use crate::own_call::own;
use crate::pass::{add_as, argument_word, bpf, Instruction, CALL_NUMBER, MARKED, VERDICT_ALLOW};
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

/// What a channel's word for the listener holds: 0, or the listener's number in the thread's process and this
/// much more.
pub(crate) const OFFERED: u32 = 1;
/// Or that the kernel's process has it.
pub(crate) const TAKEN: u32 = u32::MAX;

/// The call that hands over. The host's kernel looks at none of its arguments, and it is harmless where no
/// listener is told of it.
const CALL: libc::c_long = libc::SYS_sched_yield;

const TOLD_OF: u32 = 0x7fc0_0000;
const NEW_LISTENER: u64 = 1 << 3;
/// `SECCOMP_IOCTL_NOTIF_RECV`, `SECCOMP_IOCTL_NOTIF_SEND` and `SECCOMP_IOCTL_NOTIF_SET_FLAGS`.
const HEAR: u32 = 0xc050_2100;
const ANSWER: u32 = 0xc018_2101;
const SET_FLAGS: u32 = 0x4008_2104;
/// The other side runs on the processor that told it, both ways.
const ON_ONE_PROCESSOR: u64 = 1;

/// Has [`crate::Channel::hears_late`] called when the listener can be read, and again as long as that says so.
/// It is given the listener.
pub type Later = Box<dyn Fn(RawFd) + Send + Sync>;

/// The filter: the marked call of the handler's is told of, and every other one is for the filters before it.
fn filter() -> [Instruction; 6] {
    let load = |at| Instruction::statement(bpf::LD | bpf::W | bpf::ABS, at);
    let equal = |value, no| Instruction::jump(bpf::JMP | bpf::JEQ | bpf::K, value, 0, no);
    let ends = |verdict| Instruction::statement(bpf::RET | bpf::K, verdict);
    [
        load(CALL_NUMBER),
        equal(CALL as u32, 3),
        load(argument_word(5)),
        equal((MARKED >> 32) as u32, 1),
        ends(TOLD_OF),
        ends(VERDICT_ALLOW),
    ]
}

/// Gives the calling guest thread the filter, and returns its listener's number. `None` where the host refuses.
pub(crate) fn listen() -> Option<u32> {
    let made = add_as(&filter(), NEW_LISTENER) as i64;
    u32::try_from(made).ok()
}

/// The calling guest thread hands over, and sleeps until the kernel's side has it go on.
pub(crate) fn over() {
    // SAFETY: the call has no arguments that anybody looks at, and does nothing but this.
    unsafe { own(CALL, [0; 6]) };
}

/// Whether calls can be handed over so on this host and in this process: the reason where they cannot.
pub fn possible() -> Result<()> {
    // The filter stays with the thread that takes it.
    let tried = std::thread::Builder::new().spawn(|| {
        let ends = [Instruction::statement(bpf::RET | bpf::K, VERDICT_ALLOW)];
        let program = libc::sock_fprog {
            len: 1,
            filter: ends.as_ptr().cast_mut().cast(),
        };
        // SAFETY: plain values, and a program that lives for the call.
        let made = unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(Error::last_os_error());
            }
            let mode = libc::SECCOMP_SET_MODE_FILTER;
            libc::syscall(libc::SYS_seccomp, mode, NEW_LISTENER, &program)
        };
        if made < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: made just now, and nobody else's.
        let listener = unsafe { OwnedFd::from_raw_fd(made as RawFd) };
        ask(&listener, SET_FLAGS, ON_ONE_PROCESSOR)
    })?;
    tried
        .join()
        .unwrap_or_else(|_| Err(Error::other("the thread that tried it ended")))
}

fn ask(listener: &OwnedFd, what: u32, words: u64) -> Result<()> {
    // SAFETY: each caller gives as much room as the request's number says, or a plain value.
    match unsafe { libc::ioctl(listener.as_raw_fd(), what as _, words) } {
        done if done >= 0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

/// How far the kernel's side is with the request that the thread waits for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// The thread asked, and nobody took it.
    Asked,
    Taken,
    /// The thread waits for nothing.
    None,
}

#[derive(Default)]
struct Told {
    /// The call that the thread is in, as the host numbers them, or 0.
    call: u64,
    /// Another thread of the guest's process gives the answer to the request that was taken: until the next
    /// request is there, the thread is in no call, however many come. It says nothing more about the next
    /// one than that the thread may wait for its answer by the futex.
    out: bool,
    /// The thread found the kernel's side asleep, and the call that it makes for that was not heard of yet. It
    /// makes one at a time.
    owed: bool,
    /// [`Later`] was asked for, and has not come.
    later: bool,
    /// It was wanted again since. What comes may be about the call before, which somebody else heard of.
    again: bool,
    /// How many calls were heard of, by whoever slept near the thread, later, and by who answered, and how many
    /// were ended.
    #[cfg(debug_assertions)]
    counts: [u64; 4],
}

/// The kernel's side of it.
pub(crate) struct Listener {
    fd: OwnedFd,
    later: Later,
    told: Mutex<Told>,
    /// Somebody else looked for a call ever. Until then who waits near the thread alone reads the listener, and
    /// what it is told of is there.
    shared: AtomicBool,
    /// The eventfd that the kernel's thread near the guest's one sleeps on too, or -1.
    sleeper: AtomicI32,
    /// The guest's thread is gone, and with it all that could be heard.
    gone: AtomicBool,
}

impl Listener {
    pub(crate) fn new(fd: OwnedFd, later: Later) -> Result<Self> {
        ask(&fd, SET_FLAGS, ON_ONE_PROCESSOR)?;
        Ok(Self {
            fd,
            later,
            told: Mutex::default(),
            shared: AtomicBool::new(false),
            sleeper: AtomicI32::new(-1),
            gone: AtomicBool::new(false),
        })
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Whether a call waits to be heard of now.
    fn ready(&self) -> bool {
        let mut waits = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the one is this frame's, and the call waits for nothing.
        unsafe { libc::poll(&mut waits, 1, 0) == 1 && waits.revents & libc::POLLIN != 0 }
    }

    /// Hears of the call that waits to be. The caller has `told`, and saw that one does. 0 when the thread is
    /// not in it any more.
    fn hear(&self) -> u64 {
        // `struct seccomp_notif`, whose first word is the call's number for the host. It wants zeros.
        let mut call = [0u64; 10];
        match ask(&self.fd, HEAR, call.as_mut_ptr() as u64) {
            Ok(()) => call[0],
            Err(_) => 0,
        }
    }

    /// Has the thread go on from `call`. `false` when it is not in it any more.
    fn end(&self, call: u64) -> bool {
        // `struct seccomp_notif_resp`: the call, its result, its error and its flags.
        let mut answer = [call, 0, 0];
        call != 0 && ask(&self.fd, ANSWER, (&raw mut answer) as u64).is_ok()
    }

    /// Has the host say when the call comes that the thread is about to make.
    fn wait_for_it(&self, mut told: MutexGuard<'_, Told>) {
        let asked = std::mem::replace(&mut told.later, true);
        told.again = asked;
        // What it calls may take the lock.
        drop(told);
        if !asked {
            (self.later)(self.fd.as_raw_fd());
        }
    }

    /// The listener can be read: the thread stays in its call when it waits for an answer, and goes on when not.
    /// `late` says that [`Later`] brought this, and `true` that it is to wait for one more call. `stage` is told
    /// whether the kernel's side was not known to have been found asleep.
    pub(crate) fn hears(&self, late: bool, stage: impl Fn(bool) -> Stage) -> bool {
        let mut told = self.told();
        told.later &= !late;
        if self.shared.load(Ordering::SeqCst) && !self.ready() {
            // The other one that looks heard of it.
            let again = late && std::mem::take(&mut told.again);
            told.later |= again;
            return again;
        }
        told.again = false;
        let call = self.hear();
        if call == 0 {
            return false;
        }
        #[cfg(debug_assertions)]
        {
            told.counts[usize::from(late)] += 1;
        }
        let known = std::mem::take(&mut told.owed);
        // Whoever answers says so before it takes the lock and looks for the call.
        match stage(!known) {
            Stage::Asked => (told.call, told.out) = (call, false),
            Stage::Taken if !told.out => told.call = call,
            Stage::Taken | Stage::None => {
                self.ends(&mut told, call);
            }
        }
        drop(told);
        if late {
            // Who sleeps near the thread was woken for this call too, or not yet, and finds nothing to read any
            // more. It is to look at what the thread said all the same.
            self.news();
        }
        false
    }

    /// The thread found this side asleep, so a call comes, or came and was not heard of.
    pub(crate) fn was_found(&self) {
        self.told().owed = true;
    }

    /// The thread's answer is there. `false` when it may sleep another way.
    pub(crate) fn answers(&self) -> bool {
        let mut told = self.told();
        let call = std::mem::take(&mut told.call);
        if call != 0 {
            return self.ends(&mut told, call);
        }
        self.ends_next(told)
    }

    /// The thread is to go on now, though its answer comes later: another thread of its process gives it, beside
    /// what this side still does. So the thread goes on where the host finds a processor for it, and not on this
    /// one, and waits awake there. Both would have to share this one otherwise.
    pub(crate) fn lets_out(&self) {
        let mut told = self.told();
        told.out = true;
        if told.call == 0 && !told.owed {
            return;
        }
        // Whoever ends a call of the thread's holds `told`, so these are for this one alone.
        let _ = ask(&self.fd, SET_FLAGS, 0);
        match std::mem::take(&mut told.call) {
            0 => {
                self.ends_next_of(&mut told);
            }
            call => {
                self.ends(&mut told, call);
            }
        }
        let _ = ask(&self.fd, SET_FLAGS, ON_ONE_PROCESSOR);
        if told.owed {
            self.wait_for_it(told);
        }
    }

    /// The kernel's side leaves the thread, or answered one that said it is awake: a call that comes is heard of
    /// all the same, and one that the thread is in ends if `stage` says that it waits for nothing there.
    pub(crate) fn leaves_near(&self, stage: impl Fn() -> Stage) {
        let mut told = self.told();
        if told.call != 0 && stage() == Stage::None {
            let call = std::mem::take(&mut told.call);
            self.ends(&mut told, call);
            return;
        }
        self.ends_next(told);
    }

    /// Ends the call that is owed and that nobody heard of yet, or has it heard of once it comes. Whether it
    /// ended one.
    fn ends_next(&self, mut told: MutexGuard<'_, Told>) -> bool {
        let ended = self.ends_next_of(&mut told);
        if told.owed {
            self.wait_for_it(told);
        }
        ended
    }

    /// The first part of [`Listener::ends_next`]: `owed` stays where the call has not come.
    fn ends_next_of(&self, told: &mut Told) -> bool {
        if !told.owed {
            return false;
        }
        // Who sleeps near the thread may have been told of the call too, and looks again before it hears.
        self.shared.store(true, Ordering::SeqCst);
        if self.ready() {
            let call = self.hear();
            if call != 0 {
                told.owed = false;
                #[cfg(debug_assertions)]
                {
                    told.counts[2] += 1;
                }
                return self.ends(told, call);
            }
        }
        false
    }

    /// Has the thread go on from `call`. `false` when it is not in it any more.
    fn ends(&self, told: &mut Told, call: u64) -> bool {
        let ended = self.end(call);
        #[cfg(debug_assertions)]
        {
            told.counts[3] += u64::from(ended);
        }
        let _ = told;
        ended
    }

    /// Whether somebody sleeps near the thread.
    #[cfg(test)]
    pub(crate) fn is_slept_on(&self) -> bool {
        self.sleeper.load(Ordering::SeqCst) >= 0
    }

    /// What this side knows, in words.
    pub(crate) fn at(&self) -> String {
        let told = match self.told.try_lock() {
            Ok(told) => told,
            Err(TryLockError::Poisoned(held)) => held.into_inner(),
            Err(TryLockError::WouldBlock) => return "somebody holds what this side knows".into(),
        };
        #[cfg(debug_assertions)]
        let counts = format!(
            "; heard near {}, later {}, by who answered {}, ended {}",
            told.counts[0], told.counts[1], told.counts[2], told.counts[3]
        );
        #[cfg(not(debug_assertions))]
        let counts = "";
        format!(
            "the thread is in call {:#x}, one is owed {}, and it goes out of it {}; waited for later {}, again {}; \
             one waits to be heard of {}; who sleeps near it sleeps on {}, the thread is gone {}{counts}",
            told.call,
            told.owed,
            told.out,
            told.later,
            told.again,
            self.ready(),
            self.sleeper.load(Ordering::SeqCst),
            self.gone.load(Ordering::Relaxed)
        )
    }

    /// The kernel's side, which sleeps near the thread, is to look up.
    pub(crate) fn news(&self) {
        let sleeper = self.sleeper.load(Ordering::SeqCst);
        if sleeper >= 0 {
            let one = 1u64;
            // SAFETY: eight bytes of this frame's. The descriptor is never closed.
            unsafe { libc::write(sleeper, std::ptr::from_ref(&one).cast(), 8) };
        }
    }

    /// Sleeps while `sleeps`, until the thread hands over, there are [`Listener::news`], or for `most`. `false`
    /// when that passed.
    pub(crate) fn sleep(
        &self,
        most: Option<Duration>,
        sleeps: impl Fn() -> bool,
        stage: impl Fn(bool) -> Stage,
    ) -> bool {
        let Some(news) = own_news() else {
            // Without one it looks again at once, and whoever waits for it does not wait in vain.
            std::thread::yield_now();
            return true;
        };
        self.sleeper.store(news, Ordering::SeqCst);
        // Who has news says first that this side is awake, and then looks for the number.
        if !sleeps() {
            self.sleeper.store(-1, Ordering::SeqCst);
            return true;
        }
        let listener = match self.gone.load(Ordering::Relaxed) {
            true => -1,
            false => self.fd.as_raw_fd(),
        };
        let mut waits = [listener, news].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        let time = most.map(|most| libc::timespec {
            tv_sec: most.as_secs() as libc::time_t,
            tv_nsec: most.subsec_nanos() as libc::c_long,
        });
        let at = time.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: the two and the time are this frame's.
        let ready = unsafe { libc::ppoll(waits.as_mut_ptr(), 2, at, std::ptr::null()) };
        self.sleeper.store(-1, Ordering::SeqCst);
        if waits[1].revents & libc::POLLIN != 0 {
            let mut count = 0u64;
            // SAFETY: eight bytes of this frame's; the read waits for nothing.
            unsafe { libc::read(news, std::ptr::from_mut(&mut count).cast(), 8) };
        }
        if waits[0].revents & libc::POLLIN != 0 {
            self.hears(false, stage);
        } else if waits[0].revents != 0 {
            self.gone.store(true, Ordering::Relaxed);
        }
        ready != 0
    }
}

/// The eventfd that the calling thread sleeps on beside a listener. It stays open for good: whoever has news may
/// have its number still when the thread is gone. The threads that sleep so are the kernel's processors.
fn own_news() -> Option<RawFd> {
    thread_local! {
        static NEWS: std::cell::Cell<RawFd> = const { std::cell::Cell::new(-1) };
    }
    NEWS.with(|news| {
        if news.get() < 0 {
            // SAFETY: plain values.
            news.set(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) });
        }
        (news.get() >= 0).then(|| news.get())
    })
}
