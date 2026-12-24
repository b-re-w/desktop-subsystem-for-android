//! A channel's shared memory and its two wake-ups on Linux: a file in memory that both
//! processes map, and the host's futex on each side's own word of it. A side that sleeps waits
//! on its word while the word says it sleeps; the other side clears the word and wakes it.
//!
//! Both sides make their calls without the C library, and as a guest thread's filter lets them run
//! ([`crate::pass`]): the thread's side runs under one.

use super::{Side, Slot};
use crate::own_call::{on_descriptor, own};
use std::io::{Error, Result};
use std::os::fd::IntoRawFd;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

const LEN: usize = 4096;
/// The file's length: the page both sides use, and one that only a guest process on an ARM64 host
/// maps ([`crate::trap::CODE_AT`]). Neither takes memory before it is touched.
const FILE_LEN: u64 = 2 * LEN as u64;

/// The page's end holds what the thread's side says last ([`super::Channel::last_words`]): how long
/// it is, and the text.
const LAST: usize = LEN - 512;
const LAST_MOST: usize = 512 - 8;
const _: () = assert!(std::mem::size_of::<Slot>() <= ENDED);

/// The word before it is the id of the thread that has the channel, for as long as the thread lives
/// ([`super::Channel::ended_at`]).
const ENDED: usize = LAST - 8;

/// The descriptor a channel has no use for in its handles: one file is all it needs.
const NONE: usize = usize::MAX;

pub(crate) struct Shared {
    /// The channel's file, -1 for a page that somebody else mapped and keeps.
    file: libc::c_int,
    view: *mut Slot,
    /// The process's bell, which this side rings when it asks while the kernel let its thread go
    /// ([`super::AWAY`]); -1 for none.
    bell: AtomicI32,
    /// The word of the host thread that changes the process's memory ([`super::Channel::wakes`]); 0
    /// for none.
    mapper: AtomicU64,
}

// SAFETY: the view is only reached through `Slot`'s atomics, and the descriptor is of a file
// any thread may use.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        // The other process is given a descriptor of its own, and may not change the length.
        let file = dsx_memory::fixed_file(c"channel", FILE_LEN, cfg!(target_arch = "aarch64"))?;
        // SAFETY: the descriptor is owned by the result.
        unsafe { Self::open([file.into_raw_fd() as usize, NONE, NONE]) }
    }

    /// # Safety
    ///
    /// `handles[0]` is this process's own descriptor of a channel's file of at least `LEN`
    /// bytes, as [`Shared::handles`] gives it. The result owns it.
    pub(crate) unsafe fn open(handles: [usize; 3]) -> Result<Self> {
        let file = handles[0] as libc::c_int;
        // SAFETY: a new shared mapping of the file, wherever the host chooses.
        let view = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file,
                0,
            )
        };
        if view == libc::MAP_FAILED {
            let error = Error::last_os_error();
            // SAFETY: the descriptor is this function's to close on failure, by the contract.
            unsafe { libc::close(file) };
            return Err(error);
        }
        Ok(Self {
            file,
            view: view.cast(),
            bell: AtomicI32::new(-1),
            mapper: AtomicU64::new(0),
        })
    }

    /// The channel whose page is at `at` already, and stays there: this value neither unmaps it nor
    /// closes its file.
    ///
    /// # Safety
    ///
    /// The page is mapped there, for reading and writing, for as long as the result is used.
    unsafe fn mapped(at: u64) -> Self {
        Self {
            file: -1,
            view: at as *mut Slot,
            bell: AtomicI32::new(-1),
            mapper: AtomicU64::new(0),
        }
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
            if self.file < 0 {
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

    /// Whether there is one to wake.
    pub(crate) fn wake_mapper(&self) -> bool {
        let word = self.mapper.load(Ordering::Relaxed);
        if word != 0 {
            // SAFETY: the word is mapped while `self` is used; the call only wakes.
            unsafe { own(libc::SYS_futex, [word, libc::FUTEX_WAKE as u64, 1, 0, 0, 0]) };
        }
        word != 0
    }

    pub(crate) fn handles(&self) -> [usize; 3] {
        [self.file as usize, NONE, NONE]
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
        if self.file < 0 {
            return;
        }
        // SAFETY: the mapping and the descriptor are this value's own.
        unsafe {
            libc::munmap(self.view.cast(), LEN);
            libc::close(self.file);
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

    /// Where in the channel's page the word is that holds the id of the guest thread that has the
    /// channel, and 0 once that thread is gone from the host. The host's kernel writes it and wakes
    /// who waits for it, as the thread was made to have it do (`CLONE_CHILD_CLEARTID`).
    pub const ENDED_AT: u64 = ENDED as u64;

    /// Says that a thread is about to have the channel, whose end [`Channel::ended`] waits for.
    ///
    /// [`Channel::ended`]: super::Channel::ended
    pub fn begins(&self) {
        // Any number but 0: the thread's own takes its place.
        self.shared.word_at(ENDED).store(1, Ordering::SeqCst);
    }

    /// Returns once the thread that has the channel ([`super::Channel::begins`]) is gone from the
    /// host, or its process.
    pub fn ended(&self) {
        let word = self.shared.word_at(ENDED);
        loop {
            let now = word.load(Ordering::SeqCst);
            if now == 0 {
                return;
            }
            let wait = [
                word.as_ptr() as u64,
                libc::FUTEX_WAIT as u64,
                u64::from(now),
                0,
                0,
                0,
            ];
            // SAFETY: the word is mapped for as long as `self` lives.
            unsafe { own(libc::SYS_futex, wait) };
        }
    }

    /// The thread's process is gone, and its host threads with it: nobody waits for one any more
    /// ([`super::Channel::ended`]).
    pub fn process_ended(&self) {
        let word = self.shared.word_at(ENDED);
        word.store(0, Ordering::SeqCst);
        let every = i32::MAX as u64;
        let wake = [
            word.as_ptr() as u64,
            libc::FUTEX_WAKE as u64,
            every,
            0,
            0,
            0,
        ];
        // SAFETY: the word is mapped for as long as `self` lives.
        unsafe { own(libc::SYS_futex, wake) };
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
