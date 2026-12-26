//! A channel's shared memory and its two wake-ups on Linux: a page of a file in memory that both
//! processes map, and the host's futex on each side's own word of it. A side that sleeps waits
//! on its word while the word says it sleeps; the other side clears the word and wakes it.
//!
//! The channels of one process's threads are in one file ([`Channels`]), so that the process has each
//! one it is to map by a descriptor that it has from the start.
//!
//! Both sides make their calls without the C library, and as a guest thread's filter lets them run
//! ([`crate::pass`]): the thread's side runs under one.

use super::{Side, Slot};
use crate::own_call::{on_descriptor, own};
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, BorrowedFd, IntoRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LEN: usize = crate::pass::CHANNEL_LEN;
const PAGE: usize = 4096;
/// Whether a mapping of a channel's file may hold code, which only a guest process on an ARM64 host
/// has there ([`crate::trap::CODE_AT`]).
const RUNS: bool = cfg!(target_arch = "aarch64");
/// How much of a file a channel has: what both sides use, and on an ARM64 host one more page that only
/// the guest process maps. Neither takes memory before it is touched.
const ROOM: u64 = (LEN + if RUNS { PAGE } else { 0 }) as u64;
/// How many channels a file has room for: more than a process has threads. It is a length and no more.
const CHANNELS_MOST: u64 = 1 << 16;

/// The page's end holds what the thread's side says last ([`super::Channel::last_words`]): how long
/// it is, and the text.
const LAST: usize = LEN - 248;
const LAST_MOST: usize = 248 - 8;
const _: () = assert!(std::mem::size_of::<Slot>() <= LEFT);

/// The word before it is 1 once the thread that has the channel uses its pages no more
/// ([`super::Channel::left`]).
const LEFT: usize = LAST - 8;

/// The descriptor a channel has no use for in its handles: one file is all it needs.
const NONE: usize = usize::MAX;

/// Whose a channel's page is.
enum Page {
    /// Of a file of its own, by this descriptor. Both are this value's.
    Own(libc::c_int),
    /// The part from this byte of a file with others. The mapping is this value's.
    Part(Arc<Channels>, u64),
    /// Somebody else mapped it and keeps it.
    Theirs,
}

/// A file with room for the channels of one process. Each that is made has a part of it, which is free
/// again, and takes no memory, once the channel is dropped here. The process must have it mapped no
/// more by then.
pub struct Channels {
    file: OwnedFd,
    places: Mutex<Places>,
}

/// Which parts of the file are free: those from byte `next` on, and those that were given back.
#[derive(Default)]
struct Places {
    next: u64,
    back: Vec<u64>,
}

impl Channels {
    pub fn new() -> Result<Arc<Self>> {
        // The process has it too, and may not change the length.
        let file = dsx_memory::fixed_file(c"channels", CHANNELS_MOST * ROOM, RUNS)?;
        Ok(Arc::new(Self {
            file,
            places: Mutex::default(),
        }))
    }

    /// What the process is given.
    pub fn file(&self) -> BorrowedFd<'_> {
        std::os::fd::AsFd::as_fd(&self.file)
    }

    /// Makes a channel, as [`super::Channel::create`] does.
    pub fn channel(self: &Arc<Self>, spin: Duration) -> Result<super::Channel> {
        let at = {
            let mut places = self.places();
            match places.back.pop() {
                Some(at) => at,
                None if places.next == CHANNELS_MOST * ROOM => {
                    return Err(Error::from_raw_os_error(libc::EAGAIN));
                }
                None => {
                    places.next += ROOM;
                    places.next - ROOM
                }
            }
        };
        match view(self.file.as_raw_fd(), at) {
            Ok(view) => Ok(super::Channel {
                shared: Shared::new(Page::Part(self.clone(), at), view),
                spin,
                pace: super::Pace::default(),
            }),
            Err(error) => {
                self.places().back.push(at);
                Err(error)
            }
        }
    }

    fn places(&self) -> std::sync::MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// The part at `at` is mapped nowhere any more.
    fn give_back(&self, at: u64) {
        let how = libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE;
        // SAFETY: plain values, on this value's own file.
        let empty = unsafe {
            let file = self.file.as_raw_fd();
            libc::fallocate(file, how, at as libc::off_t, ROOM as libc::off_t)
        };
        // One that keeps what is in it would begin the next channel in the middle of a call.
        if empty == 0 {
            self.places().back.push(at);
        }
    }
}

/// Maps the page of a channel at byte `at` of `file`, wherever the host chooses.
fn view(file: libc::c_int, at: u64) -> Result<*mut Slot> {
    // SAFETY: a new shared mapping.
    let view = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            LEN,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file,
            at as libc::off_t,
        )
    };
    if view == libc::MAP_FAILED {
        return Err(Error::last_os_error());
    }
    Ok(view.cast())
}

/// Asks the host's kernel what `call` writes into `answer`, by a call that a guest thread's filter lets
/// the host's code make.
///
/// # Safety
///
/// `call` writes no more than an `answer` when its first argument is `of`.
unsafe fn asked<T>(call: libc::c_long, of: u64, answer: &mut T) {
    let at = std::ptr::from_mut(answer) as u64;
    // SAFETY: the caller's contract.
    unsafe { crate::own_call::own(call, [of, at, 0, 0, 0, 0]) };
}

/// The host's clock, which both processes of a channel read alike, in nanoseconds.
pub(crate) fn now() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the call writes one time.
    unsafe {
        asked(
            libc::SYS_clock_gettime,
            libc::CLOCK_MONOTONIC as u64,
            &mut now,
        )
    };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

/// The host's number of the calling thread.
#[cfg(feature = "counts")]
pub(crate) fn thread() -> u64 {
    // SAFETY: a plain question.
    unsafe { crate::own_call::own(libc::SYS_gettid, [0; 6]) }
}

/// The host's processor that the calling thread is on. It is asked with a call and not from the
/// C library's memory of the thread, which a guest's thread does not have.
#[cfg(feature = "counts")]
pub(crate) fn processor() -> usize {
    let mut processor: libc::c_uint = 0;
    let at = std::ptr::from_mut(&mut processor) as u64;
    // SAFETY: the call writes one number, and nothing where it is given no place.
    unsafe { crate::own_call::own(libc::SYS_getcpu, [at, 0, 0, 0, 0, 0]) };
    processor as usize
}

/// Whether one call of the host's wakes the other side and has this one sleep. The futex has no such
/// call: a wake and a wait are two, and the woken thread may be given any processor.
pub(crate) const HANDS_OVER: bool = false;

/// Whether the kernel lets a thread go while its code runs ([`super::Channel::let_go`]).
pub(crate) const LETS_GO: bool = true;

/// The nanoseconds the calling thread has run until now, to the moment. It is asked with a call that
/// needs nothing of the C library's.
pub(crate) fn used() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the call writes one time.
    unsafe {
        asked(
            libc::SYS_clock_gettime,
            libc::CLOCK_THREAD_CPUTIME_ID as u64,
            &mut now,
        )
    };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

/// [`used`], as the host shares it out between the thread's own code and the host's kernel. The host
/// brings this up to date when the thread stops running, at its ticks, and when [`used`] is asked.
pub(crate) fn parts() -> [u64; 2] {
    // SAFETY: a zeroed rusage is valid.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: the call writes one rusage.
    unsafe { asked(libc::SYS_getrusage, libc::RUSAGE_THREAD as u64, &mut usage) };
    [usage.ru_utime, usage.ru_stime]
        .map(|time| time.tv_sec as u64 * 1_000_000_000 + time.tv_usec as u64 * 1_000)
}

pub(crate) struct Shared {
    page: Page,
    view: *mut Slot,
    /// The process's bell, which this side rings when it asks while the kernel let its thread go
    /// ([`super::AWAY`]); -1 for none.
    bell: AtomicI32,
    /// The word of the host thread that changes the process's memory ([`super::Channel::wakes`]); 0
    /// for none.
    mapper: AtomicU64,
    /// Whether that thread is left asleep at the next request that would wake it
    /// ([`super::Channel::kernel_changes`]).
    left_asleep: AtomicBool,
    /// The word of the host thread that has the process's descriptors
    /// ([`super::Channel::wakes_for_descriptors`]); 0 for none.
    leader: AtomicU64,
    /// Whether the next request is one for that thread ([`super::Channel::descriptor_goes`]).
    descriptor_goes: AtomicBool,
}

// SAFETY: the view is only reached through `Slot`'s atomics, and the descriptor is of a file
// any thread may use.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        // The other process is given a descriptor of its own, and may not change the length.
        let file = dsx_memory::fixed_file(c"channel", ROOM, RUNS)?;
        // SAFETY: the descriptor is owned by the result.
        unsafe { Self::open([file.into_raw_fd() as usize, NONE, NONE]) }
    }

    /// # Safety
    ///
    /// `handles[0]` is this process's own descriptor of a channel's file of at least `LEN`
    /// bytes, as [`Shared::handles`] gives it. The result owns it.
    pub(crate) unsafe fn open(handles: [usize; 3]) -> Result<Self> {
        let file = handles[0] as libc::c_int;
        match view(file, 0) {
            Ok(view) => Ok(Self::new(Page::Own(file), view)),
            Err(error) => {
                // SAFETY: the descriptor is this function's to close on failure, by the contract.
                unsafe { libc::close(file) };
                Err(error)
            }
        }
    }

    fn new(page: Page, view: *mut Slot) -> Self {
        Self {
            page,
            view,
            bell: AtomicI32::new(-1),
            mapper: AtomicU64::new(0),
            left_asleep: AtomicBool::new(false),
            leader: AtomicU64::new(0),
            descriptor_goes: AtomicBool::new(false),
        }
    }

    /// The channel whose page is at `at` already, and stays there: this value neither unmaps it nor
    /// closes its file.
    ///
    /// # Safety
    ///
    /// The page is mapped there, for reading and writing, for as long as the result is used.
    unsafe fn mapped(at: u64) -> Self {
        Self::new(Page::Theirs, at as *mut Slot)
    }

    /// Nanoseconds on a clock that only goes on, for how long a side waits awake.
    pub(crate) fn now(&self) -> Duration {
        let mut now = [0u64; 2];
        let clock = [
            libc::CLOCK_MONOTONIC as u64,
            std::ptr::from_mut(&mut now) as u64,
            0,
            0,
            0,
            0,
        ];
        // SAFETY: the call writes the two words, a `timespec` of the host's.
        unsafe {
            if matches!(self.page, Page::Theirs) {
                // A guest process has no function of the host's for it where the C library looks.
                own(libc::SYS_clock_gettime, clock);
            } else {
                libc::clock_gettime(libc::CLOCK_MONOTONIC, now.as_mut_ptr().cast());
            }
        }
        Duration::new(now[0], now[1] as u32)
    }

    fn word_at(&self, at: usize) -> &AtomicU32 {
        // SAFETY: within the page, behind the slot, aligned; any bytes are an atomic word.
        unsafe { &*self.view.cast::<u8>().add(at).cast::<AtomicU32>() }
    }

    pub(crate) fn ring(&self) {
        let bell = self.bell.load(Ordering::Relaxed);
        if bell < 0 {
            return;
        }
        let one = 1u64;
        // The bell is an eventfd: its count goes up by one, and whoever waits on it wakes. A
        // count that is full already wakes them as well.
        let write = [bell as u64, std::ptr::from_ref(&one) as u64, 8, 0, 0, 0];
        // SAFETY: the eight bytes live for the call; the descriptor is open while `self` is used.
        unsafe { on_descriptor(libc::SYS_write, write) };
    }

    pub(crate) fn rings(&self, bell: usize) {
        self.bell.store(bell as i32, Ordering::Relaxed);
    }

    /// Wakes who changes the process's memory, unless the kernel's process makes this change itself.
    /// Whether there is such a thread.
    pub(crate) fn wake_mapper(&self) -> bool {
        let word = self.mapper.load(Ordering::Relaxed);
        // Only this thread reads and writes it.
        let left = self.left_asleep.load(Ordering::Relaxed);
        self.left_asleep.store(false, Ordering::Relaxed);
        if word != 0 && !left {
            // SAFETY: the word is mapped while `self` is used; the call only wakes.
            unsafe { own(libc::SYS_futex, [word, libc::FUTEX_WAKE as u64, 1, 0, 0, 0]) };
        }
        word != 0
    }

    /// Wakes who has the process's descriptors, if this request is one for it.
    pub(crate) fn wake_leader(&self) {
        // Only this thread reads and writes it.
        if self.descriptor_goes.load(Ordering::Relaxed) {
            self.descriptor_goes.store(false, Ordering::Relaxed);
            let word = self.leader.load(Ordering::Relaxed);
            if word != 0 {
                // SAFETY: the word is mapped while `self` is used; the call only wakes.
                unsafe { own(libc::SYS_futex, [word, libc::FUTEX_WAKE as u64, 1, 0, 0, 0]) };
            }
        }
    }

    pub(crate) fn handles(&self) -> [usize; 3] {
        match self.page {
            Page::Own(file) => [file as usize, NONE, NONE],
            Page::Part(..) | Page::Theirs => [NONE; 3],
        }
    }

    pub(crate) fn slot(&self) -> &Slot {
        // SAFETY: the view is mapped, page aligned and `LEN` bytes long for as long as `self`
        // lives, and every field of `Slot` is an atomic, valid for any bytes.
        unsafe { &*self.view }
    }

    fn word(&self, side: Side) -> &AtomicU32 {
        let slot = self.slot();
        match side {
            Side::Kernel => &slot.kernel_asleep,
            Side::Caller => &slot.caller_asleep,
        }
    }

    pub(crate) fn wake(&self, side: Side) {
        // The word is cleared already ([`super::Channel::wake`]): a side that was about to
        // sleep finds it so and does not. The futex is the shared kind, since the word is in
        // a file two processes map.
        // SAFETY: the word is mapped for as long as `self` lives; the call only wakes.
        unsafe {
            let word = self.word(side).as_ptr() as u64;
            own(libc::SYS_futex, [word, libc::FUTEX_WAKE as u64, 1, 0, 0, 0]);
        }
    }

    /// [`Shared::wake`] of the other side, and then [`Shared::sleep`] as `side`.
    pub(crate) fn hand_over(&self, side: Side, most: Option<Duration>) -> bool {
        self.wake(side.other());
        self.sleep(side, most)
    }

    /// Sleeps until `side` is woken, or for `most` if that is shorter. Returns whether it was
    /// woken.
    pub(crate) fn sleep(&self, side: Side, most: Option<Duration>) -> bool {
        let time = most.map(|most| libc::timespec {
            tv_sec: most.as_secs() as libc::time_t,
            tv_nsec: most.subsec_nanos() as libc::c_long,
        });
        let at = time.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        // The word says 1 while this side sleeps; once the other side clears it the wait does
        // not start, or ends.
        // SAFETY: the word is mapped for as long as `self` lives, and `time` outlives the call.
        let done = unsafe {
            let word = self.word(side).as_ptr() as u64;
            own(
                libc::SYS_futex,
                [word, libc::FUTEX_WAIT as u64, 1, at as u64, 0, 0],
            )
        };
        std::hint::black_box(&time);
        done != (-i64::from(libc::ETIMEDOUT)) as u64
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if matches!(self.page, Page::Theirs) {
            return;
        }
        // SAFETY: the mapping is this value's own.
        unsafe { libc::munmap(self.view.cast(), LEN) };
        match &self.page {
            // SAFETY: so is the descriptor.
            Page::Own(file) => unsafe {
                libc::close(*file);
            },
            Page::Part(channels, at) => channels.give_back(*at),
            Page::Theirs => {}
        }
    }
}

impl super::Channel {
    /// The channel whose page is mapped at `at` already, and is somebody else's to unmap: the
    /// thread's side in a guest process, whose memory the thread cannot change.
    ///
    /// # Safety
    ///
    /// The page is mapped there, for reading and writing, for as long as the result is used.
    pub unsafe fn mapped(at: u64, spin: Duration) -> Self {
        Self {
            // SAFETY: the caller's contract.
            shared: unsafe { Shared::mapped(at) },
            spin,
            pace: super::Pace::default(),
        }
    }

    /// Where in the file of its [`Channels`] this one's part begins, if it has one there.
    pub fn place(&self) -> Option<u64> {
        match self.shared.page {
            Page::Part(_, at) => Some(at),
            Page::Own(_) | Page::Theirs => None,
        }
    }

    /// Has the thread's side wake who waits at the address `word`, the host thread that changes the
    /// process's memory, whenever it asks for what ends in such a change. That thread then wakes
    /// while the kernel's side works on the answer, and not after it.
    ///
    /// # Safety
    ///
    /// `word` is an aligned word that stays mapped for as long as the channel is used.
    pub unsafe fn wakes(&self, word: u64) {
        self.shared.mapper.store(word, Ordering::Relaxed);
    }

    /// The next request ends in a change that the kernel's process makes itself, as far as this side can
    /// tell: it does not wake the thread that [`Channel::wakes`] names, which would find nothing to do.
    /// Where that is wrong the kernel's process wakes that thread, a little later.
    ///
    /// [`Channel::wakes`]: super::Channel::wakes
    pub fn kernel_changes(&self) {
        self.shared.left_asleep.store(true, Ordering::Relaxed);
    }

    /// How many orders the thread that [`Channel::wakes`] names was given, by its word; 0 without one.
    ///
    /// [`Channel::wakes`]: super::Channel::wakes
    pub fn orders(&self) -> u32 {
        match self.shared.mapper.load(Ordering::Relaxed) {
            0 => 0,
            // SAFETY: an aligned word that is mapped for as long as the channel is used, by the
            // contract of `Channel::wakes`.
            word => unsafe { &*(word as *const AtomicU32) }.load(Ordering::Acquire),
        }
    }

    /// As [`Channel::wakes`], for the host thread that has the process's descriptors, which is woken by a
    /// request that [`Channel::descriptor_goes`] was said of.
    ///
    /// # Safety
    ///
    /// As [`Channel::wakes`].
    ///
    /// [`Channel::wakes`]: super::Channel::wakes
    /// [`Channel::descriptor_goes`]: super::Channel::descriptor_goes
    pub unsafe fn wakes_for_descriptors(&self, word: u64) {
        self.shared.leader.store(word, Ordering::Relaxed);
    }

    /// The next request ends in one of the process's own descriptors being closed, as far as this side
    /// can tell. Where that is wrong a thread wakes and finds nothing to do.
    pub fn descriptor_goes(&self) {
        self.shared.descriptor_goes.store(true, Ordering::Relaxed);
    }

    /// Whether the thread that has the channel uses its pages no more, this one among them: the last
    /// thing it does there is to say so, and it rings its bell then ([`super::Channel::rings`]). It ends
    /// right after, without them.
    ///
    /// Every thread of the guest process can write that word. One that says so too early has its own
    /// pages taken from it, and one that never does keeps them: nobody waits for it.
    pub fn left(&self) -> bool {
        self.shared.word_at(LEFT).load(Ordering::SeqCst) != 0
    }

    /// The word of [`Channel::left`] and the bell, for [`crate::own_call::leave`].
    ///
    /// [`Channel::left`]: super::Channel::left
    pub(crate) fn leaves(&self) -> (*const AtomicU32, i32) {
        let bell = self.shared.bell.load(Ordering::Relaxed);
        (self.shared.word_at(LEFT), bell)
    }

    /// Leaves `pieces` for the kernel's side as why the process cannot go on, as far as there is
    /// room.
    pub fn say_last(&self, pieces: &[&str]) {
        let mut len = 0;
        for byte in pieces.iter().flat_map(|piece| piece.bytes()) {
            if len == LAST_MOST {
                break;
            }
            // SAFETY: within the page's end, which holds nothing else.
            unsafe {
                self.shared
                    .view
                    .cast::<u8>()
                    .add(LAST + 8 + len)
                    .write_volatile(byte)
            };
            len += 1;
        }
        (self.shared.word_at(LAST)).store(len as u32, Ordering::Release);
    }

    /// What the thread's side left ([`super::Channel::say_last`]). The guest's code can write there
    /// too, so what could move a terminal's cursor or change its colours is spelled out.
    pub fn last_words(&self) -> Option<String> {
        let len = self.shared.word_at(LAST).load(Ordering::Acquire) as usize;
        let bytes: Vec<u8> = (0..len.min(LAST_MOST))
            // SAFETY: within the page's end.
            .map(|at| unsafe {
                self.shared
                    .view
                    .cast::<u8>()
                    .add(LAST + 8 + at)
                    .read_volatile()
            })
            .collect();
        (!bytes.is_empty()).then(|| bytes.escape_ascii().to_string())
    }
}
