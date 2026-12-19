//! Memory two processes share on macOS, and a wake-up in it.
//!
//! The memory is a POSIX shared memory object whose name is gone as soon as it is made, so only
//! a process given its descriptor maps it. A wake-up is a word in that memory that the system's
//! wait on an address sleeps on across processes (`os_sync_wait_on_address` with its shared
//! flag): it behaves as an event that resets itself, with no object of its own to pass.

use std::ffi::{c_int, c_void, CString};
use std::io::{Error, Result};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The word is in memory more than one process maps.
const SHARED: u32 = 1;
/// A timeout is counted on the clock of `mach_absolute_time`.
const MACH_ABSOLUTE_TIME: u32 = 32;

extern "C" {
    fn os_sync_wait_on_address(addr: *mut c_void, value: u64, size: usize, flags: u32) -> c_int;
    fn os_sync_wait_on_address_with_timeout(
        addr: *mut c_void,
        value: u64,
        size: usize,
        flags: u32,
        clock: u32,
        timeout: u64,
    ) -> c_int;
    fn os_sync_wake_by_address_any(addr: *mut c_void, size: usize, flags: u32) -> c_int;
}

/// A mapping of shared memory, and its descriptor.
pub(crate) struct Mapping {
    fd: c_int,
    view: *mut u8,
    len: usize,
}

// SAFETY: the view is only reached through atomics, and the descriptor is the process's.
unsafe impl Send for Mapping {}
// SAFETY: as above.
unsafe impl Sync for Mapping {}

impl Mapping {
    /// `len` bytes of zeroes that no other process can open by a name, and that a process this
    /// one starts does not get unless it is given the descriptor.
    pub(crate) fn create(len: usize) -> Result<Self> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        // The name is only there for the moment between the open and the unlink. A name that
        // is there already, another process's, is passed over for the next one.
        let fd = loop {
            let made = MADE.fetch_add(1, Ordering::Relaxed);
            let name = format!("/dsx.{:x}.{:x}", std::process::id(), made);
            let name = CString::new(name).expect("no zero byte");
            let flags = libc::O_CREAT | libc::O_EXCL | libc::O_RDWR;
            // SAFETY: a valid name; the mode is the variadic argument shm_open takes.
            let fd = unsafe { libc::shm_open(name.as_ptr(), flags, 0o600 as libc::c_uint) };
            if fd >= 0 {
                // SAFETY: the name made above.
                unsafe { libc::shm_unlink(name.as_ptr()) };
                break fd;
            }
            let error = Error::last_os_error();
            if error.raw_os_error() != Some(libc::EEXIST) {
                return Err(error);
            }
        };
        // SAFETY: the descriptor made above.
        let ready = unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == 0
                && libc::ftruncate(fd, len as libc::off_t) == 0
        };
        if !ready {
            let error = Error::last_os_error();
            // SAFETY: as above.
            unsafe { libc::close(fd) };
            return Err(error);
        }
        // SAFETY: the descriptor is this function's, and the result owns it.
        unsafe { Self::open(fd, len) }
    }

    /// # Safety
    ///
    /// `fd` is this process's own descriptor of a shared memory object of at least `len`
    /// bytes. The result owns it.
    pub(crate) unsafe fn open(fd: c_int, len: usize) -> Result<Self> {
        // SAFETY: a new mapping of the caller's descriptor.
        let view = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if view == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(Self {
            fd,
            view: view.cast(),
            len,
        })
    }

    pub(crate) fn fd(&self) -> c_int {
        self.fd
    }

    /// The thing of type `T` at `at` of the memory.
    ///
    /// # Safety
    ///
    /// `T` is made of atomics, valid for any bytes, and fits at `at`, aligned.
    pub(crate) unsafe fn at<T>(&self, at: usize) -> &T {
        debug_assert!(at + std::mem::size_of::<T>() <= self.len);
        // SAFETY: by the caller's contract, in memory mapped for as long as `self` lives.
        unsafe { &*self.view.add(at).cast() }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the mapping and the descriptor are this value's own.
        unsafe {
            libc::munmap(self.view.cast(), self.len);
            libc::close(self.fd);
        }
    }
}

/// Wakes whoever sleeps on `word`, or the next one to sleep on it.
pub(crate) fn wake(word: &AtomicU32) {
    word.store(1, Ordering::SeqCst);
    // SAFETY: the word is in memory mapped for as long as it is borrowed. Nobody asleep on it is
    // no error here.
    unsafe { os_sync_wake_by_address_any(word.as_ptr().cast(), 4, SHARED) };
}

/// Sleeps until `word` is woken, or for `most` if that is shorter, and takes the wake-up.
/// Returns whether it was woken.
pub(crate) fn sleep(word: &AtomicU32, most: Option<Duration>) -> bool {
    let until = most.map(|most| Instant::now() + most);
    loop {
        if word.swap(0, Ordering::SeqCst) == 1 {
            return true;
        }
        let address = word.as_ptr().cast();
        // SAFETY: as in `wake`. It returns at once if the word is not zero any more.
        let slept = match until {
            None => unsafe { os_sync_wait_on_address(address, 0, 4, SHARED) },
            Some(until) => match until.checked_duration_since(Instant::now()) {
                Some(left) if !left.is_zero() => unsafe {
                    let left = left.as_nanos() as u64;
                    os_sync_wait_on_address_with_timeout(
                        address,
                        0,
                        4,
                        SHARED,
                        MACH_ABSOLUTE_TIME,
                        left,
                    )
                },
                _ => return word.swap(0, Ordering::SeqCst) == 1,
            },
        };
        if slept < 0 && Error::last_os_error().raw_os_error() == Some(libc::ETIMEDOUT) {
            return word.swap(0, Ordering::SeqCst) == 1;
        }
    }
}
