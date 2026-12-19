//! Memory two processes share, and wake-ups between them, on Linux: a file in memory
//! (`memfd_create`) that both processes map, and an `eventfd` for each side that can sleep. An
//! `eventfd` that is read is empty again, so it wakes one sleeper once, as an auto-reset event
//! does. Every descriptor is made close-on-exec: the other process is given its own.

use std::io::{Error, Result};
use std::os::fd::RawFd;
use std::time::Duration;

/// A page of shared memory and `N` wake-ups, held by descriptors.
pub(crate) struct Mapped<const N: usize> {
    memory: RawFd,
    view: *mut u8,
    events: [RawFd; N],
}

// SAFETY: the view is only reached through atomics, and descriptors may be used by any thread.
unsafe impl<const N: usize> Send for Mapped<N> {}
// SAFETY: as above.
unsafe impl<const N: usize> Sync for Mapped<N> {}

/// The length of the shared memory.
pub(crate) const LEN: usize = 4096;

fn checked(value: libc::c_int) -> Result<RawFd> {
    if value < 0 {
        Err(Error::last_os_error())
    } else {
        Ok(value)
    }
}

impl<const N: usize> Mapped<N> {
    pub(crate) fn create(name: &std::ffi::CStr) -> Result<Self> {
        let mut made = Vec::with_capacity(N + 1);
        let close = |made: &[RawFd]| {
            for &fd in made {
                // SAFETY: a descriptor this function made and nothing else holds.
                unsafe { libc::close(fd) };
            }
        };
        // SAFETY: the name is a C string; the flags are plain values.
        made.push(checked(unsafe {
            libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC)
        })?);
        // SAFETY: the descriptor is the memory file just made.
        if let Err(error) = checked(unsafe { libc::ftruncate(made[0], LEN as libc::off_t) }) {
            close(&made);
            return Err(error);
        }
        for _ in 0..N {
            // SAFETY: plain values.
            match checked(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) }) {
                Ok(fd) => made.push(fd),
                Err(error) => {
                    close(&made);
                    return Err(error);
                }
            }
        }
        let all: Vec<usize> = made.iter().map(|&fd| fd as usize).collect();
        // SAFETY: the descriptors were made above and are owned by the result.
        unsafe { Self::open(&all) }
    }

    /// # Safety
    ///
    /// The descriptors are this process's own: a memory file of at least [`LEN`] bytes, then
    /// `N` eventfds, in the order [`Mapped::handles`] gives. The result owns them.
    pub(crate) unsafe fn open(handles: &[usize]) -> Result<Self> {
        assert_eq!(handles.len(), N + 1, "a memory file and {N} wake-ups");
        let memory = handles[0] as RawFd;
        // SAFETY: `memory` is a memory file of `LEN` bytes by the caller's contract.
        let view = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                memory,
                0,
            )
        };
        if view == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        let mut events = [0; N];
        for (event, &handle) in events.iter_mut().zip(&handles[1..]) {
            *event = handle as RawFd;
        }
        Ok(Self {
            memory,
            view: view.cast(),
            events,
        })
    }

    pub(crate) fn handles(&self) -> Vec<usize> {
        std::iter::once(self.memory)
            .chain(self.events)
            .map(|fd| fd as usize)
            .collect()
    }

    pub(crate) fn view(&self) -> *mut u8 {
        self.view
    }

    pub(crate) fn wake(&self, event: usize) {
        let one = 1u64;
        // SAFETY: the eventfd is open for as long as `self` lives; eight bytes are written.
        unsafe { libc::write(self.events[event], (&one as *const u64).cast(), 8) };
    }

    /// Sleeps until `event` is woken, or for `most` if that is shorter. Returns whether it was
    /// woken.
    pub(crate) fn sleep(&self, event: usize, most: Option<Duration>) -> bool {
        let fd = self.events[event];
        if let Some(most) = most {
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let millis = most.as_millis().min(i32::MAX as u128) as libc::c_int;
            loop {
                // SAFETY: one descriptor, as the call is told.
                let ready = unsafe { libc::poll(&mut poll, 1, millis) };
                if ready == 0 {
                    return false;
                }
                if ready > 0 || Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    break;
                }
            }
        }
        let mut count = 0u64;
        loop {
            // SAFETY: eight bytes are read into the counter.
            let read = unsafe { libc::read(fd, (&mut count as *mut u64).cast(), 8) };
            if read == 8 || Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return read == 8;
            }
        }
    }
}

impl<const N: usize> Drop for Mapped<N> {
    fn drop(&mut self) {
        // SAFETY: the view and the descriptors are this value's own.
        unsafe {
            libc::munmap(self.view.cast(), LEN);
            libc::close(self.memory);
            for fd in self.events {
                libc::close(fd);
            }
        }
    }
}
