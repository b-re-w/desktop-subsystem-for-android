//! What an address space on Linux has the host's kernel do in its guest process: map, move and
//! protect memory there, and copy between it and the pool.
//!
//! The address space ([`crate::AddressSpace`]) is in the kernel's process, which decides, and the
//! guest process is another one. The host's kernel changes a process's memory map only for a
//! thread of that process, so whoever starts the guest processes gives the address space a
//! [`Calls`] that has such a thread make them.

use crate::{Access, PAGE};
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;

/// No access: any touch of the pages fails.
pub const NO_ACCESS: Access = Access {
    read: false,
    write: false,
    execute: false,
};

/// What a mapping shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shows {
    /// Nothing. It only keeps the addresses taken, with no memory set aside for it.
    Nothing,
    /// Private memory of the process's, all zeros.
    Fresh,
    /// The pool's bytes from here on, shared.
    Pool(u64),
    /// A file with no bytes ([`empty_file`]): also a debugger's read of it fails.
    Empty,
    /// The bytes from `at` of the file that was given as `number` ([`Calls::give_file`]), shared.
    File { number: u32, at: u64 },
}

impl Shows {
    /// The flags of its mapping, at an address the caller chose.
    pub fn flags(self) -> libc::c_int {
        libc::MAP_FIXED
            | match self {
                Shows::Nothing => libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                Shows::Fresh => libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                Shows::Empty => libc::MAP_SHARED | libc::MAP_NORESERVE,
                Shows::Pool(_) | Shows::File { .. } => libc::MAP_SHARED,
            }
    }
}

/// A thread of the guest's that takes private pages of its process away before its own code runs on: to ask
/// another thread of the process takes a turn on a processor each way.
pub trait Empties: Send + Sync {
    /// Has it take away the pages at the `len` bytes from `at`. `false` when it is still to do so with
    /// others.
    fn empties(&self, at: u64, len: u64) -> bool;

    /// Something else comes where the pages were. Whether they are there still, and the thread leaves
    /// them alone from now on. An error is that it says neither.
    fn takes_back(&self) -> Result<bool>;
}

/// The calls an address space needs made in its guest process. Every address and length is in
/// whole pages, and names only what the kernel says is the guest's, or the address space's own
/// room ([`crate::Room`]).
///
/// They are made in the order they are asked for. One may be made later than it is asked for, as
/// long as it is made before [`Calls::finish`] returns: its error is then the answer of a later
/// call or of `finish`. Whoever sees an error lets the process end, since nobody knows which of
/// the calls after it were made.
pub trait Calls: Send {
    /// Maps `shows` at `address` in place of what is there.
    fn map(&mut self, address: u64, len: u64, access: Access, shows: Shows) -> Result<()>;

    /// Changes what the guest's code may do with the pages. What is in them stays.
    fn protect(&mut self, address: u64, len: u64, access: Access) -> Result<()>;

    /// The private pages at `address` are moved away next, and something else is mapped there after: no
    /// thread finds an empty page at the addresses in between. It faults there instead.
    fn close(&mut self, address: u64, len: u64) -> Result<()> {
        self.protect(address, len, NO_ACCESS)
    }

    /// Moves the private pages at `from` to `to` in place of what is there, without copying them.
    /// `from` keeps an empty mapping of the same kind: were it free for a moment, another mapping
    /// could land there.
    fn move_pages(&mut self, from: u64, len: u64, to: u64) -> Result<()>;

    /// Has the process's private pages at `address` go, with what is in them. The mapping stays.
    fn empty(&mut self, address: u64, len: u64) -> Result<()>;

    /// Copies the process's bytes at `from` into the pool at `at`.
    fn save(&mut self, from: u64, len: u64, at: u64) -> Result<()>;

    /// Copies the pool's bytes at `at` to `to` in the process.
    fn load(&mut self, at: u64, len: u64, to: u64) -> Result<()>;

    /// Reads the process's bytes from `from` on into `into`, whatever the guest's code may do with them,
    /// as every call asked for so far leaves them.
    fn read(&mut self, from: u64, into: &mut [u8]) -> Result<()>;

    /// Has a page be at each of the `len` bytes from `at`, which the process may read, where the host would put
    /// one at a touch: one of zeros, which takes no memory. It is as every call asked for so far leaves them.
    fn fill(&mut self, at: u64, len: u64) -> Result<()> {
        let mut bytes = [0; PAGE as usize];
        (0..len / PAGE).try_for_each(|page| self.read(at + page * PAGE, &mut bytes))
    }

    /// Copies the page of the process's at `from`, whatever the guest's code may do with it, to the one
    /// at `to`, which it may write.
    fn copy(&mut self, from: u64, to: u64) -> Result<()>;

    /// Has the pool's bytes at `at` read as zeros, with no memory behind them.
    fn zero(&mut self, at: u64, len: u64) -> Result<()>;

    /// Has [`Shows::File`] with `number` show the calling process's `file` from now on.
    fn give_file(&mut self, number: u32, file: RawFd) -> Result<()>;

    /// Lets go of what [`Calls::give_file`] gave. The pages already mapped from it stay.
    fn take_file(&mut self, number: u32) -> Result<()>;

    /// Returns once every call asked for was made.
    fn finish(&mut self) -> Result<()>;

    /// What the host has at the page at `at` now, in words, for a message about a change that it refused.
    #[cfg(feature = "history")]
    fn said_of(&self, _at: u64) -> String {
        String::new()
    }

    /// Has every call asked for so far made, without waiting for them.
    fn leave(&mut self) -> Result<()> {
        self.finish()
    }

    /// Whether a fresh page at `at` would come with less asked of the process if the addresses around
    /// it were looked after ([`Calls::look_after`]): between which addresses they can be, as far as
    /// this knows.
    fn unlooked(&mut self, _at: u64) -> Result<Option<(u64, u64)>> {
        Ok(None)
    }

    /// The `len` bytes from `at`, where nothing is, are likely to have fresh pages: what those need of
    /// the process is done for all of them now. Nothing is there after it still. With `still` none of the
    /// process's code runs until [`Calls::finish`] returns, and the process is asked once less.
    fn look_after(&mut self, _at: u64, _len: u64, _still: bool) -> Result<()> {
        Ok(())
    }

    /// The `len` bytes from `at` are private pages of the process's own, which are there and may be read
    /// and written: what is done to them next may be done with nothing asked of the process, where that is
    /// possible.
    fn take_in(&mut self, _at: u64, _len: u64) -> Result<()> {
        Ok(())
    }

    /// Until this is said again, pages that go may be taken away by `thread`, which is the only one the
    /// guest has in the process and runs none of its code before it did so.
    fn goes_by(&mut self, _thread: Option<Arc<dyn Empties>>) {}

    /// Has the `len` bytes from `at` read as zeros and be no page of the process's own, with nothing
    /// asked of the process. `false` when that is not possible here: nothing changed then. None of the
    /// process's code runs until [`Calls::finish`] returns.
    fn show_zeros(&mut self, _at: u64, _len: u64) -> Result<bool> {
        Ok(false)
    }

    /// Has a page of the process's own come at `to`, where none is, with `access` and what is in the one
    /// at `from`, whatever may be done with that, with nothing asked of the process. `false` when that is
    /// not possible here: nothing changed then.
    fn come_as(&mut self, _from: u64, _to: u64, _access: Access) -> Result<bool> {
        Ok(false)
    }

    /// As [`Calls::unlooked`], of a place that is not the guest's.
    fn unlooked_place(&mut self, _at: u64) -> Result<Option<(u64, u64)>> {
        Ok(None)
    }

    /// The page of the process's own at `at`, which it may only read, stays there with `access`, and one
    /// with the same bytes comes at `aside`, where none is, that may be written: with nothing asked of the
    /// process. `false` when that is not possible here: nothing changed then.
    fn leave_copy(&mut self, _at: u64, _aside: u64, _access: Access) -> Result<bool> {
        Ok(false)
    }

    /// As [`Calls::protect`], of pages that are moved next: they have the access where they come to, from
    /// the first moment on.
    fn protect_to_move(&mut self, address: u64, len: u64, access: Access) -> Result<()> {
        self.protect(address, len, access)
    }

    /// Something is mapped at the `len` bytes from `at` next that these calls do not map.
    fn leave_alone(&mut self, _at: u64, _len: u64) -> Result<()> {
        Ok(())
    }

    /// Has nothing be at all the addresses that were looked after, and none be from now on.
    fn leave_all(&mut self) -> Result<()> {
        Ok(())
    }
}

/// What the guest's code may do with a page, as the host's mappings say it.
pub fn protection(access: Access) -> libc::c_int {
    (if access.read { libc::PROT_READ } else { 0 })
        | (if access.write { libc::PROT_WRITE } else { 0 })
        | (if access.execute { libc::PROT_EXEC } else { 0 })
}

/// Refuses the `len` bytes from `at` of `file` when they go past the page its end is in: a touch
/// of them would end the process that has them mapped.
pub fn within_file(file: RawFd, at: u64, len: u64) -> Result<()> {
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut about: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: the call writes at most the structure to `about`; a value that is no descriptor
    // of this process makes it fail.
    if unsafe { libc::fstat(file, &mut about) } != 0 {
        return Err(Error::last_os_error());
    }
    let pages = (about.st_size as u64).div_ceil(PAGE) * PAGE;
    if at.checked_add(len).is_none_or(|end| end > pages) {
        return Err(Error::new(
            ErrorKind::UnexpectedEof,
            "the pages are past the end of the file",
        ));
    }
    Ok(())
}

/// A file in memory that has no bytes ([`Shows::Empty`]).
pub fn empty_file() -> Result<OwnedFd> {
    // SAFETY: the name ends in a zero byte; the flags are plain values.
    let made = unsafe { libc::memfd_create(c"shelf".as_ptr(), libc::MFD_CLOEXEC) };
    if made < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: the descriptor was made above and is this function's own.
    Ok(unsafe { OwnedFd::from_raw_fd(made) })
}

/// Has `call` move the `len` bytes at `from` to `to`, whole or else page by page: the host moves
/// only what one mapping of its holds, and pages that came to lie side by side from different
/// places may be in several.
pub fn move_whole_or_by_page(
    from: u64,
    len: u64,
    to: u64,
    mut call: impl FnMut(u64, u64, u64) -> Result<()>,
) -> Result<()> {
    match call(from, len, to) {
        Err(error) if error.raw_os_error() == Some(libc::EFAULT) && len > PAGE => {
            (0..len / PAGE).try_for_each(|page| call(from + page * PAGE, PAGE, to + page * PAGE))
        }
        moved => moved,
    }
}
