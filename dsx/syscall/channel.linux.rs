//! A channel's shared memory and its two wake-ups on Linux: a file in memory that both
//! processes map, and the host's futex on each side's own word of it. A side that sleeps waits
//! on its word while the word says it sleeps; the other side clears the word and wakes it.

use super::{Side, Slot};
use std::io::{Error, Result};
use std::sync::atomic::AtomicU32;
use std::time::Duration;

const LEN: usize = 4096;
const _: () = assert!(std::mem::size_of::<Slot>() <= LEN);

/// The descriptor a channel has no use for in its handles: one file is all it needs.
const NONE: usize = usize::MAX;

pub(crate) struct Shared {
    file: libc::c_int,
    view: *mut Slot,
}

// SAFETY: the view is only reached through `Slot`'s atomics, and the descriptor is of a file
// any thread may use.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn create() -> Result<Self> {
        // No name in any file system, and closed in a program this process starts: the other
        // process is given a descriptor of its own.
        // SAFETY: the name is a string that ends in a zero byte; the flags are plain values.
        let file = unsafe { libc::memfd_create(c"channel".as_ptr(), libc::MFD_CLOEXEC) };
        if file < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: the descriptor was made above and is this function's own.
        if unsafe { libc::ftruncate(file, LEN as libc::off_t) } != 0 {
            let error = Error::last_os_error();
            // SAFETY: the descriptor is this function's to close on failure.
            unsafe { libc::close(file) };
            return Err(error);
        }
        // SAFETY: the descriptor is owned by the result.
        unsafe { Self::open([file as usize, NONE, NONE]) }
    }

    /// # Safety
    ///
    /// `handles[0]` is this process's own descriptor of a channel's file of at least `LEN`
    /// bytes, as [`Shared::handles`] gives it. The result owns it.
    pub(crate) unsafe fn open(handles: [usize; 3]) -> Result<Self> {
        let file = handles[0] as libc::c_int;
        // SAFETY: a new shared mapping of the file, anywhere the host chooses.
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
        })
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
        // SAFETY: the mapping and the descriptor are this value's own.
        unsafe {
            libc::munmap(self.view.cast(), LEN);
            libc::close(self.file);
        }
    }
}
