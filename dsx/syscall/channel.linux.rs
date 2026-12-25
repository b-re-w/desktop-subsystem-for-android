//! A channel's shared memory and its two wake-ups on Linux: a file in memory that both
//! processes map, and the host's futex on each side's own word of it. A side that sleeps waits
//! on its word while the word says it sleeps; the other side clears the word and wakes it.

use super::{Side, Slot};
use std::io::{Error, Result};
use std::os::fd::IntoRawFd;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::time::Duration;

const LEN: usize = crate::pass::CHANNEL_LEN;
const _: () = assert!(std::mem::size_of::<Slot>() <= LEN);

/// The descriptor a channel has no use for in its handles: one file is all it needs.
const NONE: usize = usize::MAX;

/// The host's clock, which both processes of a channel read alike, in nanoseconds.
pub(crate) fn now() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the call writes one time.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

/// The host's number of the calling thread.
#[cfg(feature = "counts")]
pub(crate) fn thread() -> u64 {
    // SAFETY: a plain question.
    unsafe { libc::syscall(libc::SYS_gettid) as u64 }
}

/// The host's processor that the calling thread is on. It is asked with a call and not from the
/// C library's memory of the thread, which a guest's thread does not have.
#[cfg(feature = "counts")]
pub(crate) fn processor() -> usize {
    let mut processor: libc::c_uint = 0;
    let none = std::ptr::null_mut::<libc::c_uint>();
    // SAFETY: the call writes one number, and nothing where it is given no place.
    unsafe { libc::syscall(libc::SYS_getcpu, &mut processor, none, none) };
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
        libc::syscall(
            libc::SYS_clock_gettime,
            libc::CLOCK_THREAD_CPUTIME_ID,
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
    unsafe { libc::syscall(libc::SYS_getrusage, libc::RUSAGE_THREAD, &mut usage) };
    [usage.ru_utime, usage.ru_stime]
        .map(|time| time.tv_sec as u64 * 1_000_000_000 + time.tv_usec as u64 * 1_000)
}

pub(crate) struct Shared {
    file: libc::c_int,
    view: *mut Slot,
    /// The process's bell, which this side rings when it asks while the kernel let its thread go
    /// ([`super::AWAY`]); -1 for none.
    bell: AtomicI32,
    /// The view is at an address its opener chose, which keeps an empty mapping when it goes.
    placed: bool,
}

// SAFETY: the view is only reached through `Slot`'s atomics, and the descriptor is of a file
// any thread may use.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        // The other process is given a descriptor of its own, and may not change the length.
        let file = dsx_memory::fixed_file(c"channel", LEN as u64, false)?;
        // SAFETY: the descriptor is owned by the result.
        unsafe { Self::open([file.into_raw_fd() as usize, NONE, NONE]) }
    }

    /// # Safety
    ///
    /// `handles[0]` is this process's own descriptor of a channel's file of at least `LEN`
    /// bytes, as [`Shared::handles`] gives it. The result owns it.
    pub(crate) unsafe fn open(handles: [usize; 3]) -> Result<Self> {
        // SAFETY: the caller's contract.
        unsafe { Self::open_at(handles, None) }
    }

    /// [`Shared::open`], mapped exactly at `at` when it is given, in place of what is there: the
    /// host process of a guest process keeps everything of its own among its pages of the host
    /// (`[host]`). Its page keeps an empty mapping when the channel goes.
    ///
    /// # Safety
    ///
    /// As [`Shared::open`]; the [`crate::pass::CHANNEL_LEN`] bytes at `at` are the caller's to
    /// replace.
    pub(crate) unsafe fn open_at(handles: [usize; 3], at: Option<u64>) -> Result<Self> {
        let file = handles[0] as libc::c_int;
        let (address, fixed) = match at {
            Some(at) => (at as *mut libc::c_void, libc::MAP_FIXED),
            None => (std::ptr::null_mut(), 0),
        };
        // SAFETY: a new shared mapping of the file, where the caller said or anywhere the host
        // chooses.
        let view = unsafe {
            libc::mmap(
                address,
                LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | fixed,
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
            placed: at.is_some(),
        })
    }

    pub(crate) fn ring(&self) {
        let bell = self.bell.load(Ordering::Relaxed);
        if bell < 0 {
            return;
        }
        let one = 1u64;
        // The bell is an eventfd: its count goes up by one, and whoever waits on it wakes. A
        // count that is full already wakes them as well.
        // SAFETY: the eight bytes live for the call; the descriptor is open while `self` is used.
        unsafe { libc::write(bell, std::ptr::from_ref(&one).cast(), 8) };
    }

    pub(crate) fn rings(&self, bell: usize) {
        self.bell.store(bell as i32, Ordering::Relaxed);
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
            libc::syscall(
                libc::SYS_futex,
                self.word(side).as_ptr(),
                libc::FUTEX_WAKE,
                1,
                std::ptr::null::<libc::timespec>(),
            );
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
        let time = time.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        // The word says 1 while this side sleeps; once the other side clears it the wait does
        // not start, or ends.
        // SAFETY: the word is mapped for as long as `self` lives, and `time` outlives the call.
        let done = unsafe {
            libc::syscall(
                libc::SYS_futex,
                self.word(side).as_ptr(),
                libc::FUTEX_WAIT,
                1,
                time,
            )
        };
        done == 0 || Error::last_os_error().raw_os_error() != Some(libc::ETIMEDOUT)
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: the mapping and the descriptor are this value's own. A view at a chosen
        // address leaves an empty mapping that takes no memory, so the address is never free
        // for something else to land on.
        unsafe {
            if self.placed {
                libc::mmap(
                    self.view.cast(),
                    LEN,
                    libc::PROT_NONE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED,
                    -1,
                    0,
                );
            } else {
                libc::munmap(self.view.cast(), LEN);
            }
            libc::close(self.file);
        }
    }
}

impl super::Channel {
    /// [`super::Channel::open`] with the channel's memory exactly at `at`, in place of what is
    /// there, which keeps an empty mapping when the channel goes: the host process of a guest
    /// process keeps everything of its own among its pages of the host.
    ///
    /// # Safety
    ///
    /// As [`super::Channel::open`]; the [`crate::pass::CHANNEL_LEN`] bytes at `at` are the caller's to
    /// replace.
    pub unsafe fn open_at(handles: [usize; 3], spin: Duration, at: u64) -> std::io::Result<Self> {
        Ok(Self {
            // SAFETY: the caller's contract.
            shared: unsafe { Shared::open_at(handles, Some(at))? },
            spin,
            pace: super::Pace::default(),
        })
    }
}
