//! A process's own pages on Linux: private memory at the guest's addresses, and the shelf, the
//! places of those that are at no guest address.
//!
//! An empty place is a mapping of a file of no bytes: any touch of it fails, from this process
//! and from the kernel's (which reads `/proc/<pid>/mem` or writes with `process_vm_writev`), so
//! an empty place never reads as a page of zeros. A page moves onto its place and off it with
//! `mremap`, which moves the page and copies nothing; the addresses it left keep an empty
//! mapping, so no address of the process is ever free for something else to land on.

use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// Maps `len` bytes at `address` as `flags` say, in place of what is there.
///
/// # Safety
///
/// The bytes are the caller's to replace.
pub(crate) unsafe fn map_fixed(
    address: u64,
    len: u64,
    protection: libc::c_int,
    flags: libc::c_int,
    file: libc::c_int,
    at: u64,
) -> Result<()> {
    // SAFETY: the caller's contract; the call touches nothing but those addresses.
    let made = unsafe {
        libc::mmap(
            address as *mut libc::c_void,
            len as usize,
            protection,
            flags | libc::MAP_FIXED,
            file,
            at as libc::off_t,
        )
    };
    if made == libc::MAP_FAILED {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// Has the host give the `len` bytes at `address`, private memory of which only a few pages are
/// written, a page at a time. A host set to use huge pages everywhere would otherwise give one
/// for the first byte written, and hold all that lies around it.
///
/// It is advice: where the host does not take it everything works, and may take more memory,
/// which is said once. A host with no huge pages refuses it too, and that costs nothing.
///
/// # Safety
///
/// The bytes are a mapping of the caller's.
pub(crate) unsafe fn small_pages(address: u64, len: u64) {
    static SAID: std::sync::Once = std::sync::Once::new();
    // SAFETY: the caller's contract; what is in the memory stays.
    let done = unsafe {
        libc::madvise(
            address as *mut libc::c_void,
            len as usize,
            libc::MADV_NOHUGEPAGE,
        )
    };
    if done == 0 {
        return;
    }
    let why = Error::last_os_error();
    if std::path::Path::new("/sys/kernel/mm/transparent_hugepage").exists() {
        SAID.call_once(|| {
            eprintln!(
                "the host does not keep memory that is mostly empty in small pages ({why}): \
                 one entry in use may take a whole huge page of memory"
            );
        });
    }
}

#[cfg(test)]
type Moved = Box<dyn FnMut(u64, u64)>;

#[cfg(test)]
thread_local! {
    /// Called with where pages were and where they are now, before anything else is done to
    /// either address: what another thread of the process finds there.
    pub(crate) static MOVED: std::cell::RefCell<Option<Moved>> = const { std::cell::RefCell::new(None) };
}

/// Moves the private pages of the `len` bytes at `from` to `to`, in place of what is there,
/// without copying them. `from` keeps an empty mapping of the same kind when `keep` says so, and
/// has nothing there otherwise ([`unmap`]).
///
/// `from` is never free while this runs: the host keeps its mapping as the pages leave, and
/// [`unmap`] then replaces that in one step. Were the addresses free between the two calls,
/// another thread's mapping could land on them, and the empty mapping would take its place.
///
/// The host moves only what one mapping of its holds; pages that came to lie side by side from
/// different places may be in several, and then move one by one.
///
/// # Safety
///
/// Both ranges are the caller's; `from` is private memory of this process.
pub(crate) unsafe fn move_pages(from: u64, len: u64, to: u64, keep: bool) -> Result<()> {
    let call = |from: u64, len: u64, to: u64| {
        let flags = libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED | libc::MREMAP_DONTUNMAP;
        // SAFETY: the caller's contract.
        let moved = unsafe {
            libc::mremap(
                from as *mut libc::c_void,
                len as usize,
                len as usize,
                flags,
                to as *mut libc::c_void,
            )
        };
        if moved == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(())
    };
    match call(from, len, to) {
        Err(error) if error.raw_os_error() == Some(libc::EFAULT) && len > crate::PAGE => {
            let mut done = 0;
            while done < len {
                call(from + done, crate::PAGE, to + done)?;
                done += crate::PAGE;
            }
        }
        moved => moved?,
    }
    #[cfg(test)]
    MOVED.with_borrow_mut(|moved| moved.iter_mut().for_each(|moved| moved(from, to)));
    if keep {
        return Ok(());
    }
    // The addresses keep the pages' old mapping, empty now: the empty mapping of any address the
    // process lets go takes its place, with nothing set aside for it.
    // SAFETY: the caller's contract; nothing is there any more.
    unsafe { unmap(from, len) }
}

/// Changes what the guest's code may do with the `len` bytes at `address`.
///
/// # Safety
///
/// The bytes are the caller's.
pub(crate) unsafe fn protect(address: u64, len: u64, protection: libc::c_int) -> Result<()> {
    // SAFETY: the caller's contract; the pages keep what is in them.
    if unsafe { libc::mprotect(address as *mut libc::c_void, len as usize, protection) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// Takes away what is mapped in the `len` bytes at `address`, and leaves an empty mapping there:
/// private, with no access and no memory behind it, which any touch faults on as on nothing.
///
/// The addresses stay taken so that nothing of the host process's own ever lands on them: in a
/// guest process every address outside the host's own pages (`[host]`) is the guest's, and the
/// host's kernel places a mapping that names no address (the C library's memory, a thread's
/// stack) only where the process has nothing. The host's own pages are then the one place left.
///
/// # Safety
///
/// The bytes are the caller's, and nothing uses them any more.
pub(crate) unsafe fn unmap(address: u64, len: u64) -> Result<()> {
    // SAFETY: the caller's contract.
    unsafe {
        map_fixed(
            address,
            len,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        )
    }
}

/// The shelf: the places of the process's own pages.
pub(crate) struct Reserved {
    base: *mut u8,
    /// A file in memory that has no bytes, mapped over every empty place.
    empty: OwnedFd,
}

// SAFETY: the addresses are raw memory reached through pointers the callers answer for.
unsafe impl Send for Reserved {}
// SAFETY: as above.
unsafe impl Sync for Reserved {}

impl Reserved {
    /// # Safety
    ///
    /// As [`crate::own::Own::shelf`].
    pub(crate) unsafe fn at(base: u64, len: usize, pool: &crate::PoolFile) -> Result<Self> {
        // SAFETY: the name ends in a zero byte; the flags are plain values.
        let made = unsafe { libc::memfd_create(c"shelf".as_ptr(), libc::MFD_CLOEXEC) };
        if made < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: the descriptor was made above and is this function's own.
        let made = unsafe { OwnedFd::from_raw_fd(made) };
        // The host gives the lowest free number, which in a guest process is one of the guest's:
        // it is closed when the process goes on with another program, and a file the guest is
        // given may take its place. The pool's file is where the process keeps its own.
        // SAFETY: plain values; the result is a new descriptor of this process's.
        let file =
            unsafe { libc::fcntl(made.as_raw_fd(), libc::F_DUPFD_CLOEXEC, pool.descriptor()) };
        if file < 0 {
            return Err(Error::last_os_error());
        }
        let shelf = Self {
            base: base as *mut u8,
            // SAFETY: the descriptor was made above and is this value's own.
            empty: unsafe { OwnedFd::from_raw_fd(file) },
        };
        shelf.clear(0, len)?;
        Ok(shelf)
    }

    pub(crate) fn base(&self) -> *mut u8 {
        self.base
    }

    pub(crate) fn clear(&self, at: usize, len: usize) -> Result<()> {
        // No memory is set aside for it, and a touch of it fails: the file has no page there.
        // SAFETY: the places are this value's, as `Own` checked.
        unsafe {
            map_fixed(
                self.base as u64 + at as u64,
                len as u64,
                libc::PROT_NONE,
                libc::MAP_SHARED | libc::MAP_NORESERVE,
                self.empty.as_raw_fd(),
                0,
            )
        }
    }

    pub(crate) unsafe fn put(&self, from: u64, at: usize, len: usize) -> Result<()> {
        let to = self.base as u64 + at as u64;
        // SAFETY: the caller's contract. The kernel's process reads and writes a page on its
        // place, so it may be written whatever the guest's code had.
        unsafe {
            move_pages(from, len as u64, to, true)?;
            protect(to, len as u64, libc::PROT_READ | libc::PROT_WRITE)
        }
    }

    pub(crate) unsafe fn take(
        &self,
        at: usize,
        len: usize,
        to: u64,
        protection: libc::c_int,
    ) -> Result<()> {
        let from = self.base as u64 + at as u64;
        // SAFETY: the caller's contract. The pages take their access along, so no thread writes
        // one at `to` that it may only read. The places keep an empty private mapping, which the
        // file of no bytes then takes the place of.
        unsafe {
            protect(from, len as u64, protection)?;
            move_pages(from, len as u64, to, true)?;
        }
        self.clear(at, len)
    }

    pub(crate) fn show(&self, pool: &crate::PoolFile, at: usize, len: usize) -> Result<()> {
        // SAFETY: the places are this value's, as `Own` checked.
        unsafe {
            map_fixed(
                self.base as u64 + at as u64,
                len as u64,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                pool.descriptor(),
                at as u64,
            )
        }
    }
}
